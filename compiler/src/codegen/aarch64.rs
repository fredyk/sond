// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Minimal AArch64 (ARM64) code generation for the C-ABI shared-library path
//! (`--shared`/`--object`) under `--target aarch64`.
//!
//! Scope: the pure-logic INTEGER core of a C-ABI plugin library: integer params, module
//! constants, `if/else`, `return`, comparisons, `&& ||`, integer arithmetic/bitwise/shift over
//! every integer kind (`aarch64_int.rs`), and `f64`/`f32` floating point (`aarch64_float.rs`).
//! It emits GNU-as AArch64 assembly (AAPCS64), assembled+linked by a cross/NDK `cc` (the host has
//! no ARM toolchain). It GROWS VIA TDD exactly as the first x86-64 backend did; constructs it does
//! not cover yet hit a clear `todo!()`.
//!
//! The accumulator scheme mirrors the x86-64 backend (`codegen/mod.rs`): every expression leaves
//! its result in `x0`; a binary operator spills the left operand (a 16-byte-aligned push on `sp`)
//! while the right is computed; params/locals live in the frame and are addressed from the frame
//! pointer `x29`, so the operand spills never disturb them. A narrow or unsigned integer is held
//! in `x0` sign- or zero-extended from its width, as on x86-64 (`aarch64_int.rs`); a float leaves
//! its value in `d0` instead (`aarch64_float.rs`).

use crate::ast::{Arg, BinOp, Block, Expr, Function, Global, Stmt, Type, UnOp, Visibility};
use std::collections::{HashMap, HashSet};

#[path = "neon.rs"]
mod neon;

#[path = "aarch64_float.rs"]
mod float;

#[path = "aarch64_int.rs"]
mod int;

#[cfg(test)]
#[path = "aarch64_int_tests.rs"]
mod int_tests;
use float::{float_kind_of_type, Fk, FloatSig};

/// Emit a C-ABI shared object's worth of AArch64 assembly for the integer core.
pub fn emit_shared_aarch64_g(globals: &[Global], funcs: &[Function]) -> String {
    let mut cg = A64::default();
    cg.shared_arena_boundary = true;
    cg.collect_globals(globals);
    // The thread-local arena control block [next_free, block_end, total] the allocator bumps
    // through, then the free-list heads. Zero-initialized: the first allocation sees an empty block
    // and maps one.
    cg.global_bss.push(("sond_arena_tcb".to_string(), super::ARENA_TCB_BYTES));
    cg.fn_names = funcs.iter().map(|f| f.name.clone()).collect();
    cg.fn_rets = funcs
        .iter()
        .map(|f| (f.name.clone(), f.ret.as_ref().map_or(super::Ty::I64, super::kind_of_type)))
        .collect();
    for f in funcs {
        let fsig = FloatSig {
            params: f.params.iter().map(|p| float_kind_of_type(&p.ty)).collect(),
            ret: f.ret.as_ref().and_then(float_kind_of_type),
        };
        cg.fsigs.insert(f.name.clone(), fsig);
        let sig = neon::NeonSig {
            params: f.params.iter().map(|p| crate::vector::vty_of_type(&p.ty)).collect(),
            ret: f.ret.as_ref().and_then(crate::vector::vty_of_type),
            avx2: f.target_features.iter().any(|t| t == "avx2"),
        };
        cg.vsigs.insert(f.name.clone(), sig);
    }
    cg.line(".text");
    for f in funcs {
        cg.function(f);
    }
    cg.emit_view_alloc_helper();
    cg.emit_fmod_helper();
    // Only `pub fn` is exported from the `.so`; a private one stays callable within the library
    // but out of the dynamic symbol table.
    for f in funcs {
        if f.vis != Visibility::Pub {
            cg.line(&format!(".hidden {}", msym(&f.name)));
        }
    }
    cg.emit_data();
    cg.emit_rodata();
    cg.emit_neon_rodata();
    cg.emit_gnu_stack_note();
    cg.out
}

/// Rewrite a user symbol name that would collide, case-insensitively, with an AArch64 register or
/// reserved operand keyword, so the assembler reads it as a label rather than a register. The real
/// case is SHA-256's helper functions `s0`/`S0`/`s1`/`S1`, which clash with the SIMD registers
/// `s0`..`s31`, and the assembler ignores case, so `bl s0` is read as a branch to a register and
/// rejected. The mangling preserves case (so `s0` and `S0` stay two distinct symbols) and prefixes,
/// so it cannot collide with a register or, barring a user symbol literally named `__sond_s0`, with
/// another symbol. A name that does not collide passes through unchanged, so every C-ABI
/// export keeps its exact name.
fn msym(name: &str) -> String {
    if is_reserved_asm_name(name) {
        format!("__sond_{name}")
    } else {
        name.to_string()
    }
}

/// Whether `name` is, ignoring case, an AArch64 register name or reserved operand keyword that the
/// assembler would refuse to treat as an ordinary label.
fn is_reserved_asm_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    // A register file entry is the letter followed by its number in canonical spelling: `s0` and
    // `s31` match, but `s00`, `s32` and `s0x` do not.
    let canonical = |rest: &str, max: u32| -> bool {
        rest.parse::<u32>()
            .ok()
            .filter(|k| *k <= max)
            .map(|k| k.to_string() == rest)
            .unwrap_or(false)
    };
    for (prefix, max) in [
        ('x', 30u32), ('w', 30), ('s', 31), ('d', 31), ('b', 31),
        ('h', 31), ('q', 31), ('v', 31), ('z', 31), ('p', 15),
    ] {
        if let Some(rest) = n.strip_prefix(prefix) {
            if canonical(rest, max) {
                return true;
            }
        }
    }
    matches!(
        n.as_str(),
        "sp" | "wsp" | "lr" | "fp" | "pc" | "xzr" | "wzr" | "nzcv"
            | "eq" | "ne" | "cs" | "hs" | "cc" | "lo" | "mi" | "pl" | "vs" | "vc"
            | "hi" | "ls" | "ge" | "lt" | "gt" | "le" | "al" | "nv"
    )
}

#[derive(Default)]
struct A64 {
    out: String,
    /// The source line of the statement being emitted (0: none yet), for [`super::Unsupported`].
    cur_line: u32,
    labels: usize,
    /// name -> byte offset from `x29` (negative: the frame grows down from the saved FP/LR pair).
    locals: HashMap<String, i32>,
    /// Local array name -> byte offset from `x29` of its storage (its slot holds that address).
    array_base: HashMap<String, i32>,
    /// Element kind of each parameter/local typed as a view (`u8[n]`), which sets the index width.
    view_elem: HashMap<String, super::Ty>,
    /// Locals bound to a string literal. Here they hold its BYTES, so they cannot be indexed as the
    /// code points a `string` promises.
    string_locals: HashSet<String>,
    ret_label: String,
    /// Where a division that has no result goes; emitted once, and only if the function divides.
    trap_label: Option<String>,
    global_names: HashSet<String>,
    global_data: Vec<(String, i64)>,
    /// String-literal globals: `(name, rodata label)`. The data word is the ADDRESS of the bytes,
    /// so a `Var` load of the name yields the pointer (what a `string` binding holds).
    global_str_data: Vec<(String, String)>,
    /// Word-array table globals `let NAME[N] = [..]` (the crypto constants): `(name, words, N)`,
    /// emitted as a `.data` table padded to N words.
    global_array_data: Vec<(String, Vec<i64>, usize)>,
    /// Uninitialized buffer globals `let mut NAME[N]` (scratch space like dns_pkt / resolv_buf):
    /// `(name, byte_len)`, reserved zero-filled in `.bss` rather than materialized as N stored
    /// words. The name is an address (in `global_addr_names`).
    global_bss: Vec<(String, i64)>,
    /// Globals whose NAME is an ADDRESS, not a value (the array tables and bss buffers): a `Var`
    /// must form the address (adrp/add) rather than dereference it.
    global_addr_names: HashSet<String>,
    fn_names: HashSet<String>,
    /// Enclosing loops, innermost last: `(top label, end label)`. A `continue` branches to the
    /// top (re-tests the condition), a `break` to the end.
    loop_labels: Vec<(String, String)>,
    /// Interned string literals: `(rodata label, bytes)`. Equal contents share one label, so a
    /// literal used twice is the same address.
    strings: Vec<(String, String)>,
    /// `--shared`: seed the reserved arena register (x28) at each `pub fn` boundary. The host
    /// enters an export with x28 holding ITS value, so a boundary saves it, points it at the
    /// static `sond_arena_tcb` block, and restores it on return. Mirrors the x86-64 `%r15` path.
    shared_arena_boundary: bool,
    /// Some `let v: T[n]` reserves from the arena: emit `sond_view_alloc`.
    uses_view_alloc: bool,
    /// Some float `%`: emit `sond_fmod`.
    uses_fmod: bool,
    /// Every function's vector signature (`neon.rs`).
    vsigs: HashMap<String, neon::NeonSig>,
    /// Vector locals and parameters of the function being emitted: type and frame offset.
    vvars: HashMap<String, (crate::vector::VTy, i32)>,
    /// The vector slots sit below this many bytes of integer frame; `vslots` are in use.
    vbase: i32,
    vslots: i32,
    /// Vector constants in `.rodata`: label and bytes.
    vconsts: Vec<(String, Vec<u8>)>,
    /// Float kind of each float parameter/local of the function being emitted.
    ftypes: HashMap<String, Fk>,
    /// Float kind of each float module-level variable.
    global_ftypes: HashMap<String, Fk>,
    /// Element kind of each parameter/local that is an `f64` or `f32` view.
    fview: HashMap<String, Fk>,
    /// Every function's float parameters and result.
    fsigs: HashMap<String, FloatSig>,
    /// The float kind the function being emitted returns, if it returns a float.
    cur_ret: Option<Fk>,
    /// Integer kind of each parameter and local of the function being emitted, as far as the
    /// emission has reached (a `let` records its kind where it is emitted, as on x86-64).
    var_types: HashMap<String, super::Ty>,
    /// Integer kind of each module-level scalar declared with a type.
    global_types: HashMap<String, super::Ty>,
    /// The integer kind every function returns.
    fn_rets: HashMap<String, super::Ty>,
}

impl A64 {
    fn line(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn fresh_label(&mut self, prefix: &str) -> String {
        let l = format!(".L{prefix}{}", self.labels);
        self.labels += 1;
        l
    }

    /// Record module-level scalar `i64` constants (`let PR_X: i64 = N`). The pure core uses only
    /// integer-literal initializers; anything else is not supported yet.
    fn collect_globals(&mut self, globals: &[Global]) {
        // Pre-resolve constant scalar globals (fixpoint) so a later initializer can read an earlier
        // one regardless of source order: in particular the compiler-seeded `__target_*__` marker,
        // which lets `let SYS_socket = if __target_aarch64__ == 1 { 198 } else { 41 }` fold to the
        // aarch64 syscall number. Mirrors the x86-64 backend's `set_globals`.
        let mut env: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
        loop {
            let mut progress = false;
            for g in globals {
                if env.contains_key(&g.name)
                    || matches!(g.init, Expr::Str(_))
                    || g.array_len.is_some()
                {
                    continue;
                }
                if let Some(v) = super::const_eval_i64_env(&g.init, &env) {
                    env.insert(g.name.clone(), v);
                    progress = true;
                }
            }
            if !progress {
                break;
            }
        }
        for g in globals {
            self.global_names.insert(g.name.clone());
            // A string-literal global holds the ADDRESS of its interned .rodata bytes. The parser
            // lowers `let X: string = ".."` to ty=View(u32,n)+init=Str, so match the init (not the
            // type), exactly as the x86-64 backend does.
            if let Expr::Str(s) = &g.init {
                let label = self.intern_string(s);
                self.global_str_data.push((g.name.clone(), label));
                continue;
            }
            // A word-array table `let NAME[N] = [c0, c1, ..]` (the crypto constants): a `.data`
            // table of N words; NAME resolves to the base address so `NAME[i]` indexes it. Elements
            // are constant integers (hex literals in the crypto tables).
            if let Some(n) = g.array_len {
                self.global_addr_names.insert(g.name.clone());
                match &g.init {
                    // `let NAME[N] = [c0, c1, ..]`: a constant `.data` table of N words.
                    Expr::List(items) => {
                        let words: Vec<i64> = items
                            .iter()
                            .map(|e| {
                                super::const_eval_i64_env(e, &env).unwrap_or_else(|| {
                                    super::unsupported(
                                        super::AARCH64,
                                        format!("the array global `{}` with elements that are not constant integers", g.name),
                                    )
                                })
                            })
                            .take(n as usize)
                            .collect();
                        self.global_array_data.push((g.name.clone(), words, n as usize));
                    }
                    // `let mut NAME[N]` with no initializer: a scratch buffer. Reserve N words
                    // (N*8 bytes) in `.bss` instead of storing N zero words in the binary.
                    _ => self.global_bss.push((g.name.clone(), n * 8)),
                }
                continue;
            }
            // A float global is the IEEE double of its literal (an `f32` one rounded to a single
            // first), as on x86-64.
            let fk = g.ty.as_ref().and_then(float_kind_of_type);
            if fk.is_some() || matches!(g.init, Expr::Decimal(_)) {
                let k = fk.unwrap_or(Fk::F64);
                let bits = super::decimal_literal_bits(&g.init)
                    .or_else(|| super::const_eval_i64_env(&g.init, &env).map(|n| (n as f64).to_bits()))
                    .unwrap_or_else(|| {
                        super::unsupported(super::AARCH64, format!("the float global `{}` with a value that is not a constant", g.name))
                    });
                let bits = if k == Fk::F32 {
                    ((f64::from_bits(bits) as f32) as f64).to_bits()
                } else {
                    bits
                };
                self.global_ftypes.insert(g.name.clone(), k);
                self.global_data.push((g.name.clone(), bits as i64));
                continue;
            }
            // Fold a scalar initializer to its i64, exactly as the x86-64 backend does. This covers
            // plain literals AND constant integer expressions like `let HCLI_ERR_DNS = 0 - 1` (a
            // `Binary(Sub, 0, 1)`), which the networking stdlib uses for its error codes.
            match super::const_eval_i64_env(&g.init, &env) {
                Some(word) => {
                    // The word is the initializer as written, not truncated, as on x86-64.
                    if let Some(ty) = &g.ty {
                        self.global_types.insert(g.name.clone(), super::kind_of_type(ty));
                    }
                    self.global_data.push((g.name.clone(), word))
                }
                None => super::unsupported(
                    super::AARCH64,
                    format!("the global `{}` with a value that is not a constant integer", g.name),
                ),
            }
        }
    }

    // ---- function frame -----------------------------------------------------------------

    /// Emits one source function. A construct this back end has no code for stops the emission
    /// with an [`super::Unsupported`] that names `func` and the line being emitted.
    fn function(&mut self, func: &Function) {
        self.cur_line = 0;
        super::naming_the_function(self, &func.name, |cg| cg.cur_line, |cg| cg.function_body(func))
    }

    fn function_body(&mut self, func: &Function) {
        self.locals.clear();
        self.var_types.clear();
        self.view_elem.clear();
        self.string_locals.clear();
        self.vvars.clear();
        self.ftypes.clear();
        self.fview.clear();
        self.cur_ret = func.ret.as_ref().and_then(float_kind_of_type);
        self.vslots = 0;
        self.trap_label = None;
        if func.is_interrupt {
            super::unsupported(super::AARCH64, "an interrupt function".to_string());
        }
        self.ret_label = self.fresh_label("ret");

        // An AVX2 function has no AArch64 body: it is reached only under `cpu_has_avx2()`,
        // which is 0 here. A trap, should anything get in anyway.
        if self.vsigs.get(&func.name).is_some_and(|s| s.avx2) {
            let fsym = msym(&func.name);
            self.line(".p2align 2");
            self.line(&format!(".globl {fsym}"));
            self.line(&format!("{fsym}:"));
            self.line("    brk #0xa2");
            return;
        }

        // The frame is the x86-64 backend's, computed by the same walk: it reaches every `let` and
        // `let a[N]` wherever an expression can hold one, and its offsets are relative to the frame
        // pointer, which is x29 here.
        let layout = super::frame_layout(func);
        let nparams = layout.params.len();
        for p in &func.params {
            if let Type::View(elem, _) = &p.ty {
                self.view_elem.insert(p.name.clone(), super::kind_of_type(elem));
                if let Some(k) = float_kind_of_type(elem) {
                    self.fview.insert(p.name.clone(), k);
                }
            }
            if let Some(k) = float_kind_of_type(&p.ty) {
                self.ftypes.insert(p.name.clone(), k);
            }
        }
        for (name, off, kind) in &layout.params {
            self.locals.insert(name.clone(), *off);
            self.var_types.insert(name.clone(), *kind);
        }
        for (name, off) in &layout.locals {
            self.locals.insert(name.clone(), *off);
        }
        // The named return lives in its own slot, where the postconditions read it.
        if let Some((name, off)) = &layout.ret_name {
            self.locals.insert(name.clone(), *off);
            if let Some(k) = self.cur_ret {
                self.ftypes.insert(name.clone(), k);
            }
        }
        // Two branches may each declare an array of the same name; they share the widest region.
        // Each entry's region runs from its base up to the previous entry's base.
        self.array_base.clear();
        let mut lens = Vec::new();
        super::collect_arrays(&func.body, &mut lens);
        let mut widest: HashMap<String, i64> = HashMap::new();
        for ((name, _, base), (_, words)) in layout.arrays.iter().zip(&lens) {
            if widest.get(name).is_none_or(|w| words > w) {
                widest.insert(name.clone(), *words);
                self.array_base.insert(name.clone(), *base);
            }
        }
        let frame = layout.frame;
        self.vbase = frame;

        // A C-ABI export is entered from the host, which owns x28; save and seed it here so the
        // arena allocator (reached via arena_tcb() = x28) has its control block. Private functions
        // are only called from within the library, where x28 is already the arena, so they inherit
        // it untouched. The saved x28 sits between the frame record and the incoming stack
        // arguments, which are read past it (`pre` below).
        let boundary = self.shared_arena_boundary && func.vis == Visibility::Pub;

        let fsym = msym(&func.name);
        self.line(".p2align 2");
        self.line(&format!(".globl {fsym}"));
        self.line(&format!("{fsym}:"));
        if boundary {
            self.line("    str x28, [sp, #-16]!"); // save the host's x28
        }
        // Prologue: save FP/LR, set the frame pointer, reserve the locals area.
        self.line("    stp x29, x30, [sp, #-16]!");
        self.line("    mov x29, sp");
        // The frame size is final only once the body has claimed its vector slots: it is
        // inserted here afterwards.
        let frame_mark = self.out.len();
        if boundary {
            self.line("    adrp x28, sond_arena_tcb"); // seed the arena pointer
            self.line("    add x28, x28, #:lo12:sond_arena_tcb");
        }
        // Spill incoming args into their parameter slots (AAPCS64). Integers take x0..x7; floats
        // and 128-bit vectors share v0..v7, numbered apart from the integers. What overflows its
        // class's registers is on the caller's stack, in argument order, just above this frame's
        // saved record (and above the boundary's saved x28: `pre`): 8 bytes for an integer or a
        // float, 16 at a 16-byte boundary for a vector. Values from the stack are carried in x10 /
        // v16, since the frame helpers use x9 to materialize large offsets.
        let pre = if boundary { 16 } else { 0 };
        let (mut ni, mut nv, mut nsaa) = (0usize, 0usize, 0i32);
        let mut incoming = |size: i32| {
            nsaa = (nsaa + size - 1) / size * size;
            let src = 16 + pre + nsaa;
            nsaa += size;
            src
        };
        for i in 0..nparams {
            let off = -8 * (i as i32 + 1);
            if let Some(v) = func.params.get(i).and_then(|p| crate::vector::vty_of_type(&p.ty)) {
                if nv < 8 {
                    self.neon_param(&func.params[i].name, v, &format!("q{nv}"));
                } else {
                    self.load_frame("q16", incoming(16));
                    self.neon_param(&func.params[i].name, v, "q16");
                }
                nv += 1;
                continue;
            }
            if let Some(k) = func.params.get(i).and_then(|p| float_kind_of_type(&p.ty)) {
                let reg = if nv < 8 {
                    nv
                } else {
                    let src = incoming(8);
                    self.load_frame(if k == Fk::F32 { "s16" } else { "d16" }, src);
                    16
                };
                if k == Fk::F32 {
                    self.line(&format!("    fcvt d{reg}, s{reg}"));
                }
                self.store_frame(&format!("d{reg}"), off);
                nv += 1;
                continue;
            }
            if ni < 8 {
                self.store_frame(&format!("x{ni}"), off);
            } else {
                self.load_frame("x10", incoming(8));
                self.store_frame("x10", off);
            }
            ni += 1;
        }
        // A narrow integer argument arrives with the bits above its width unspecified (AAPCS64):
        // hold it canonical from here on.
        for (name, off, kind) in &layout.params {
            if !kind.is_float() && kind.bits() < 64 && !self.ftypes.contains_key(name) {
                self.load_frame("x0", *off);
                self.canon(*kind);
                self.store_frame("x0", *off);
            }
        }

        // Preconditions: checked on entry, with the parameters in scope, as on x86-64.
        self.contract_guard(&func.requires);

        // Leaves the function's value in x0 (a vector in q0, a float in d0).
        match self.cur_ret {
            Some(k) => self.fblock(&func.body, k),
            None => self.block(&func.body),
        }

        let total = frame + 16 * self.vslots;
        if total > 0 {
            let body = self.out.split_off(frame_mark);
            self.sp_adjust("sub", total);
            self.out.push_str(&body);
        }

        self.line(&format!("{}:", self.ret_label.clone()));
        // Postconditions: checked at every exit, with the result bound to the named return.
        let result = if self.cur_ret.is_some() { "d0" } else { "x0" };
        if let Some(off) = layout.ret_slot {
            self.store_frame(result, off);
            self.contract_guard(&func.ensures);
            self.load_frame(result, off);
        }
        if self.cur_ret == Some(Fk::F32) {
            self.line("    fcvt s0, d0"); // an f32 result travels as a single
        }
        // Epilogue: drop the locals area (mov sp,x29 also absorbs any unbalanced operand spill),
        // restore FP/LR, restore the host's x28 at a boundary, return. Result is already in x0.
        self.line("    mov sp, x29");
        self.line("    ldp x29, x30, [sp], #16");
        if boundary {
            self.line("    ldr x28, [sp], #16"); // restore the host's x28
        }
        self.line("    ret");
        if let Some(trap) = self.trap_label.take() {
            self.line(&format!("{trap}:"));
            self.line("    brk #1");
        }
    }

    /// Stop the program at a contract proposition that does not hold, as the x86-64 backend does.
    fn contract_guard(&mut self, props: &[Expr]) {
        for p in props {
            let ok = self.fresh_label("ok");
            self.expr(p);
            self.line(&format!("    cbnz x0, {ok}"));
            self.line("    brk #1");
            self.line(&format!("{ok}:"));
        }
    }

    /// `x0 / x1` has no result when the divisor is 0 or, `signed`, the quotient overflows
    /// (MIN / -1). `sdiv`/`udiv` answer 0 and MIN there; the program must stop instead, as
    /// `idiv`/`div` make it stop on x86-64.
    fn guard_division(&mut self, signed: bool) {
        let trap = match &self.trap_label {
            Some(l) => l.clone(),
            None => {
                let l = self.fresh_label("trap");
                self.trap_label = Some(l.clone());
                l
            }
        };
        self.line(&format!("    cbz x1, {trap}"));
        if !signed {
            return;
        }
        let ok = self.fresh_label("div");
        self.line("    cmn x1, #1");
        self.line(&format!("    b.ne {ok}"));
        self.line("    cmp x0, #1"); // overflows only for i64::MIN
        self.line(&format!("    b.vs {trap}"));
        self.line(&format!("{ok}:"));
    }

    /// `let name: elem[len]`: zeroed storage from the arena, its address in the local's slot.
    fn reserve_view(&mut self, name: &str, elem_ty: &Type, len: &str, value: &Expr) {
        let fk = float_kind_of_type(elem_ty);
        let elem = match fk {
            Some(Fk::F32) => super::Ty::I32,
            Some(_) => super::Ty::I64,
            None => super::kind_of_type(elem_ty),
        };
        match len.parse::<i64>() {
            Ok(n) => self.expr(&Expr::Int(n)),
            Err(_) => self.expr(&Expr::Var(len.to_string())),
        }
        self.scale_index(elem);
        self.line("    bl sond_view_alloc");
        self.uses_view_alloc = true;
        let off = self.slot(name);
        self.store_frame("x0", off);
        if let (Some(k), Expr::List(items)) = (fk, value) {
            self.float_view_items(off, items, k);
        } else if let Expr::List(items) = value {
            for (i, item) in items.iter().enumerate() {
                self.expr(item); // element -> x0
                self.load_frame("x1", off); // base
                let byte = i * (elem.bits() as usize / 8);
                self.line(&format!("    movz x2, #{}", byte & 0xffff));
                if byte > 0xffff {
                    self.line(&format!("    movk x2, #{}, lsl #16", byte >> 16));
                }
                self.line(match elem.bits() {
                    8 => "    strb w0, [x1, x2]",
                    16 => "    strh w0, [x1, x2]",
                    32 => "    str w0, [x1, x2]",
                    _ => "    str x0, [x1, x2]",
                });
            }
        }
    }

    /// The arena bump behind a view reservation: x0 bytes in, address out. The same three-word
    /// control block (x28) and discipline as `heap_alloc`, so both share one arena. A non-positive
    /// length gets the current cursor: a negative one must not walk it backwards.
    fn emit_view_alloc_helper(&mut self) {
        if !self.uses_view_alloc {
            return;
        }
        for line in [
            ".text",
            "sond_view_alloc:",
            "    cmp x0, #0",
            "    b.le .Lva_empty",
            "    add x9, x0, #7",
            "    and x9, x9, #-8", // x9: the request, rounded to the 8-byte grain
            "    ldp x0, x2, [x28]", // next free byte, block end
            "    add x3, x0, x9",
            "    cmp x3, x2",
            "    b.ls .Lva_fit",
            "    mov x1, #0x1000000", // a fresh block: 16 MiB, or the request if larger
            "    cmp x9, x1",
            "    csel x1, x9, x1, hi",
            "    mov x10, x1",
            "    mov x0, #0",
            "    mov x2, #3",  // PROT_READ|PROT_WRITE
            "    mov x3, #34", // MAP_PRIVATE|MAP_ANONYMOUS
            "    mov x4, #-1",
            "    mov x5, #0",
            "    mov x8, #222", // SYS_mmap
            "    svc #0",
            "    add x2, x0, x10",
            "    str x2, [x28, #8]",
            "    add x3, x0, x9",
            ".Lva_fit:",
            "    str x3, [x28]",
            "    ldr x2, [x28, #16]",
            "    add x2, x2, x9",
            "    str x2, [x28, #16]",
            "    ret",
            ".Lva_empty:",
            "    ldr x0, [x28]",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// The element kind an indexed access of `base` uses: the view's own, else a 64-bit word.
    fn index_elem(&self, base: &Expr) -> super::Ty {
        let Expr::Var(name) = base else { return super::Ty::I64 };
        let global_str = !self.locals.contains_key(name)
            && self.global_str_data.iter().any(|(g, _)| g == name);
        if global_str || self.string_locals.contains(name) {
            super::unsupported(super::AARCH64, format!("indexing the string `{name}`"));
        }
        let elem = self.view_elem.get(name).copied().unwrap_or(super::Ty::I64);
        assert!(!elem.is_float(), "aarch64 codegen: the f64 view `{name}` is indexed as a float");
        elem
    }

    /// x0 <- x0 scaled from an element index to a byte offset.
    fn scale_index(&mut self, elem: super::Ty) {
        match elem.bits() {
            8 => {}
            16 => self.line("    lsl x0, x0, #1"),
            32 => self.line("    lsl x0, x0, #2"),
            _ => self.line("    lsl x0, x0, #3"),
        }
    }

    /// x2 <- the byte offset of word `i`.
    fn load_word_offset(&mut self, i: usize) {
        self.line(&format!("    movz x2, #{}", (i * 8) & 0xffff));
        if i * 8 > 0xffff {
            self.line(&format!("    movk x2, #{}, lsl #16", (i * 8) >> 16));
        }
    }

    fn slot(&self, name: &str) -> i32 {
        *self
            .locals
            .get(name)
            .unwrap_or_else(|| panic!("aarch64 codegen: unknown variable `{name}`"))
    }

    /// x9 <- x29 + off, using ADD/SUB immediate (12-bit, optionally shifted left by 12). This is how
    /// a frame slot beyond STUR/LDUR's signed 9-bit reach ([-256, 255]) is addressed: the scaled
    /// unsigned LDR/STR offset cannot be negative, so the address is materialized instead. x9 is the
    /// backend's address scratch and is never kept live across a frame access.
    fn materialize_frame_addr(&mut self, off: i32) {
        let (op, mag) = if off >= 0 { ("add", off as u32) } else { ("sub", (-off) as u32) };
        let lo = mag & 0xfff;
        let hi = mag >> 12;
        assert!(hi <= 0xfff, "aarch64 codegen: frame offset {off} too large to address");
        if hi == 0 {
            self.line(&format!("    {op} x9, x29, #{lo}"));
        } else {
            self.line(&format!("    {op} x9, x29, #{hi}, lsl #12"));
            if lo != 0 {
                self.line(&format!("    {op} x9, x9, #{lo}"));
            }
        }
    }

    /// Store x-register `src` to the frame slot at [x29 + off], picking a form the assembler
    /// accepts at any frame size (STUR within reach, else an address materialized in x9).
    fn store_frame(&mut self, src: &str, off: i32) {
        if (-256..=255).contains(&off) {
            self.line(&format!("    stur {src}, [x29, #{off}]"));
        } else {
            self.materialize_frame_addr(off);
            self.line(&format!("    str {src}, [x9]"));
        }
    }

    /// Load the frame slot at [x29 + off] into x-register `dst`, at any frame size (see `store_frame`).
    fn load_frame(&mut self, dst: &str, off: i32) {
        if (-256..=255).contains(&off) {
            self.line(&format!("    ldur {dst}, [x29, #{off}]"));
        } else {
            self.materialize_frame_addr(off);
            self.line(&format!("    ldr {dst}, [x9]"));
        }
    }

    /// Adjust sp by `bytes` (reserve with "sub" in the prologue), splitting the 12-bit immediate
    /// across two instructions when the frame exceeds 4095 bytes.
    fn sp_adjust(&mut self, op: &str, bytes: i32) {
        let mag = bytes as u32;
        let lo = mag & 0xfff;
        let hi = mag >> 12;
        assert!(hi <= 0xfff, "aarch64 codegen: frame {bytes} too large");
        if hi != 0 {
            self.line(&format!("    {op} sp, sp, #{hi}, lsl #12"));
        }
        if lo != 0 || hi == 0 {
            self.line(&format!("    {op} sp, sp, #{lo}"));
        }
    }

    // ---- statements ---------------------------------------------------------------------

    fn block(&mut self, block: &Block) {
        for (i, stmt) in block.stmts.iter().enumerate() {
            if let Some(&l) = block.stmt_lines.get(i)
                && l > 0
            {
                self.cur_line = l;
            }
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.expr(tail);
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        if self.neon_stmt(stmt) {
            return;
        }
        match stmt {
            // `let a[N]`: the slot holds the address of the reserved words. A list initializer fills
            // them; with none (`let p: Point`, `let a: Point[3]`) they are cleared on every run of
            // the declaration, as on x86-64.
            Stmt::Let { name, value, array_len: Some(words), .. } => {
                // A struct returned by value arrives in registers; this backend has no such return.
                if matches!(value, Expr::Call(..)) {
                    super::unsupported(super::AARCH64, format!("the local `{name}` initialized from a call that returns a struct by value"));
                }
                self.var_types.insert(name.clone(), super::Ty::I64);
                let off = self.slot(name);
                self.materialize_frame_addr(self.array_base[name]);
                self.line("    mov x0, x9");
                self.store_frame("x0", off);
                if matches!(value, Expr::Int(0)) && *words > 0 {
                    let again = self.fresh_label("zero");
                    self.load_imm(*words);
                    self.load_frame("x1", off);
                    self.line(&format!("{again}:"));
                    self.line("    str xzr, [x1], #8");
                    self.line("    subs x0, x0, #1");
                    self.line(&format!("    b.ne {again}"));
                }
                if let Expr::List(items) = value {
                    for (i, item) in items.iter().enumerate() {
                        self.expr(item); // element -> x0
                        self.load_frame("x1", off); // base
                        self.load_word_offset(i);
                        self.line("    str x0, [x1, x2]");
                    }
                }
            }
            Stmt::Let { name, ty, value, .. } => {
                if let Some(t) = ty {
                    if let Type::View(elem, _) = t {
                        if matches!(value, Expr::Str(_)) && **elem == Type::Named("u32".into()) {
                            self.string_locals.insert(name.clone());
                        }
                        self.view_elem.insert(name.clone(), super::kind_of_type(elem));
                        match float_kind_of_type(elem) {
                            Some(k) => self.fview.insert(name.clone(), k),
                            None => self.fview.remove(name),
                        };
                    }
                }
                // `let x: f64 = ..` / `let x = 1.5`: a float in its slot.
                let declared = ty.as_ref().and_then(float_kind_of_type);
                if let Some(k) = declared.or_else(|| if ty.is_none() { self.fty(value) } else { None }) {
                    self.var_types.remove(name);
                    self.float_let(name, value, k);
                    return;
                }
                self.ftypes.remove(name);
                // The declared kind is authoritative; without one the value's kind is the local's.
                let recorded = ty.as_ref().map_or_else(|| self.ity(value), super::kind_of_type);
                // `let ar: u8[n]` (or with a list to its right) RESERVES n elements, as on x86-64.
                if let (Some(Type::View(elem, Some(len))), Expr::Int(0) | Expr::List(_)) = (ty, value)
                {
                    self.reserve_view(name, elem, len, value);
                    self.var_types.insert(name.clone(), recorded);
                    return;
                }
                // `let q = v` keeps indexing at v's element width.
                if let (None, Expr::Var(src)) = (ty, value) {
                    if let Some(k) = self.view_elem.get(src).copied() {
                        self.view_elem.insert(name.clone(), k);
                    }
                    if let Some(k) = self.fview.get(src).copied() {
                        self.fview.insert(name.clone(), k);
                    }
                    if self.string_locals.contains(src) {
                        self.string_locals.insert(name.clone());
                    }
                }
                self.expr(value);
                self.canon(recorded); // a narrow local is truncated to its width
                let off = self.slot(name);
                self.store_frame("x0", off);
                self.var_types.insert(name.clone(), recorded);
            }
            Stmt::Assign { target, value } => match target {
                Expr::Var(name) if self.fty(target).is_some() => {
                    let k = self.fty(target).expect("checked by the guard");
                    self.float_assign(name, value, k);
                }
                Expr::Index(base, index) if self.fview_of(base).is_some() => {
                    let k = self.fview_of(base).expect("checked by the guard");
                    self.float_index_assign(base, index, value, k);
                }
                Expr::Var(name) => {
                    self.expr(value);
                    if self.locals.contains_key(name) {
                        let off = self.slot(name);
                        self.store_frame("x0", off);
                    } else if self.global_names.contains(name) {
                        // A mutable module-level scalar (e.g. the SHA hash state H0..H7): store the
                        // new value back to its .data word.
                        let sym = msym(name);
                        self.line(&format!("    adrp x1, {sym}"));
                        self.line(&format!("    str x0, [x1, #:lo12:{sym}]"));
                    } else {
                        panic!("aarch64 codegen: assignment to unknown variable `{name}`");
                    }
                }
                // `c[i] = v`: store a word at base + index*8 (word-scaled, matching the indexed
                // read). The net code fills dns_pkt / resolv_buf this way.
                Expr::Index(base, index) => {
                    let elem = self.index_elem(base);
                    self.expr(base);
                    self.line("    str x0, [sp, #-16]!"); // push base
                    self.expr(index);
                    self.scale_index(elem);
                    self.line("    str x0, [sp, #-16]!"); // push scaled index
                    self.expr(value); // value -> x0
                    self.line("    ldr x1, [sp], #16"); // scaled index -> x1
                    self.line("    ldr x2, [sp], #16"); // base -> x2
                    self.line("    add x1, x2, x1"); // address
                    self.line(match elem.bits() {
                        8 => "    strb w0, [x1]",
                        16 => "    strh w0, [x1]",
                        32 => "    str w0, [x1]",
                        _ => "    str x0, [x1]",
                    });
                }
                other => super::unsupported(super::AARCH64, format!("assigning to `{}`", crate::ptrcheck::expr_as_written(other))),
            },
            Stmt::Return(Some(e)) => {
                match self.cur_ret {
                    Some(k) => self.foperand(e, k),
                    None => self.expr(e),
                }
                self.line(&format!("    b {}", self.ret_label.clone()));
            }
            Stmt::Return(None) => {
                self.line("    mov x0, #0");
                self.line(&format!("    b {}", self.ret_label.clone()));
            }
            Stmt::Expr(e) => self.expr(e),
            // The unified `for`: `for <cond> { .. }` (while-style) or `for { .. }` (infinite, when
            // `cond` is None). Shape: top label; evaluate the condition and skip to the end when it
            // is false (none for an infinite loop); body; branch back to the top; end label. A
            // desugared range-for arrives here as a conditional loop with its counter increment
            // already woven into the body by the parser, so nothing extra is needed for it.
            Stmt::For { cond, body, .. } => {
                let start = self.fresh_label("for");
                let end = self.fresh_label("endfor");
                self.loop_labels.push((start.clone(), end.clone()));
                self.line(&format!("{start}:"));
                if let Some(c) = cond {
                    self.expr(c);
                    self.line(&format!("    cbz x0, {end}")); // condition == 0 -> exit
                }
                self.block(body);
                self.line(&format!("    b {start}"));
                self.line(&format!("{end}:"));
                self.loop_labels.pop();
            }
            // `break` leaves the nearest enclosing loop; `continue` jumps to its top (which
            // re-tests the condition: the range-for step was woven in before every `continue`).
            Stmt::Break => {
                let end = self
                    .loop_labels
                    .last()
                    .map(|(_, e)| e.clone())
                    .expect("aarch64 codegen: `break` outside a loop");
                self.line(&format!("    b {end}"));
            }
            Stmt::Continue => {
                let start = self
                    .loop_labels
                    .last()
                    .map(|(s, _)| s.clone())
                    .expect("aarch64 codegen: `continue` outside a loop");
                self.line(&format!("    b {start}"));
            }
            other => super::unsupported(super::AARCH64, format!("the statement `{}`", super::stmt_as_written(other))),
        }
    }

    // ---- expressions --------------------------------------------------------------------

    fn expr(&mut self, expr: &Expr) {
        if self.neon_vty(expr).is_some() {
            self.neon_expr(expr);
            return;
        }
        // A float value goes to d0.
        if let Some(k) = self.fty(expr) {
            self.fexpr(expr, k);
            return;
        }
        match expr {
            Expr::Int(n) => self.load_imm(*n),
            // `x as T` to an integer or pointer type (a float target was taken above).
            Expr::Cast(inner, ty) => self.cast_to_integer(inner, ty),
            Expr::Bool(b) => self.load_imm(*b as i64),
            Expr::Var(name) => {
                if self.locals.contains_key(name) {
                    let off = self.slot(name);
                    self.load_frame("x0", off);
                } else if self.global_addr_names.contains(name) {
                    // An array-table global: the name labels storage, so its value is its ADDRESS.
                    let sym = msym(name);
                    self.line(&format!("    adrp x0, {sym}"));
                    self.line(&format!("    add x0, x0, #:lo12:{sym}"));
                } else if self.global_names.contains(name) {
                    let sym = msym(name);
                    self.line(&format!("    adrp x0, {sym}"));
                    self.line(&format!("    ldr x0, [x0, #:lo12:{sym}]"));
                } else {
                    panic!("aarch64 codegen: unknown variable `{name}`");
                }
            }
            Expr::Binary(op, l, r) => self.binary(op, l, r),
            Expr::Unary(op, e) => {
                self.expr(e);
                match op {
                    UnOp::Neg => self.line("    neg x0, x0"),
                    UnOp::BitNot => self.line("    mvn x0, x0"),
                    UnOp::Deref => panic!("a dereference reached code generation: the pointer pass must lower `*p` first"),
                    UnOp::Not => {
                        self.line("    cmp x0, #0");
                        self.line("    cset x0, eq");
                    }
                }
            }
            Expr::If { cond, then_branch, else_branch } => {
                self.if_else(cond, then_branch, else_branch.as_deref())
            }
            // A string literal lowers to the address of its interned `.rodata` bytes (NUL-
            // terminated by `.asciz`), which is what a `let x: string` binding holds.
            Expr::Str(s) => {
                let label = self.intern_string(s);
                self.line(&format!("    adrp x0, {label}"));
                self.line(&format!("    add x0, x0, #:lo12:{label}"));
            }
            Expr::Call(callee, args) => self.call(callee, args),
            // `s.utf8`: a string's byte pointer. For a literal the inner expression is the rodata
            // address; for a `let x: string` local the inner `Var` loads the slot, which already
            // holds that address (the binding stored it). Either way, evaluating the inner yields
            // the pointer. (The pure core binds each string once to a literal, so a local's slot is
            // always a valid bytes pointer: no path-dependent code-point case to reject.)
            Expr::Field(inner, field) if field == "utf8" => self.expr(inner),
            // `base[index]`: an 8-byte word, or the element width of a typed view.
            Expr::Index(base, index) => {
                let elem = self.index_elem(base);
                self.expr(base);
                self.line("    str x0, [sp, #-16]!"); // push base
                self.expr(index);
                self.scale_index(elem);
                self.line("    ldr x1, [sp], #16"); // base
                self.line("    add x0, x1, x0");
                self.line(match (elem.bits(), elem.is_unsigned()) {
                    (8, true) => "    ldrb w0, [x0]",
                    (8, false) => "    ldrsb x0, [x0]",
                    (16, true) => "    ldrh w0, [x0]",
                    (16, false) => "    ldrsh x0, [x0]",
                    (32, true) => "    ldr w0, [x0]",
                    (32, false) => "    ldrsw x0, [x0]",
                    _ => "    ldr x0, [x0]",
                });
            }
            other => super::unsupported(super::AARCH64, format!("the expression `{}`", crate::ptrcheck::expr_as_written(other))),
        }
    }

    /// Load an arbitrary `i64` immediate with movz/movk (no literal pool, deterministic for any
    /// value including negatives).
    fn load_imm(&mut self, n: i64) {
        let u = n as u64;
        let h0 = u & 0xffff;
        self.line(&format!("    movz x0, #{h0}"));
        for (shift, half) in [(16u32, (u >> 16) & 0xffff), (32, (u >> 32) & 0xffff), (48, (u >> 48) & 0xffff)] {
            if half != 0 {
                self.line(&format!("    movk x0, #{half}, lsl #{shift}"));
            }
        }
    }

    fn binary(&mut self, op: &BinOp, l: &Expr, r: &Expr) {
        // `&&`/`||` short-circuit, so the right side is not always evaluated.
        if matches!(op, BinOp::And | BinOp::Or) {
            self.logical(op, l, r);
            return;
        }
        if self.fty(l).is_some() || self.fty(r).is_some() {
            if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge) {
                self.fcompare(op, l, r);
                return;
            }
            super::unsupported(super::AARCH64, format!("the operator {op:?} on a float"));
        }
        self.expr(l);
        self.line("    str x0, [sp, #-16]!"); // push left (keep sp 16-aligned)
        self.expr(r);
        self.line("    mov x1, x0"); // right -> x1
        self.line("    ldr x0, [sp], #16"); // pop left -> x0
        self.int_binary_op(op, l, r);
    }

    /// Evaluates two operands into `x0` (left) and `x1` (right).
    fn operands_x0_x1(&mut self, l: &Expr, r: &Expr) {
        self.expr(l);
        self.line("    str x0, [sp, #-16]!"); // push left (keep sp 16-aligned)
        self.expr(r);
        self.line("    mov x1, x0"); // right -> x1
        self.line("    ldr x0, [sp], #16"); // pop left -> x0
    }

    /// An amount that does not fit stops the program (`brk`) instead of wrapping: falls through
    /// to the trap unless condition `ok` holds.
    fn money_overflow_trap(&mut self, ok: &str) {
        let label = self.fresh_label("money_ok");
        self.line(&format!("    b.{ok} {label}"));
        self.line("    brk #0xa3");
        self.line(&format!("{label}:"));
    }

    /// The arithmetic intrinsics (`crate::intrinsics`), each its one instruction (the rotate-left
    /// is a rotate-right by the negated amount: aarch64 has only `ror`).
    fn intrinsic(&mut self, name: &str, args: &[Arg]) {
        let arg = |i: usize| &args[i].value;
        match name {
            "mulhi_u64" | "mulhi_i64" | "mullo_u64" | "mullo_i64" => {
                self.operands_x0_x1(arg(0), arg(1));
                let insn = match name {
                    "mulhi_u64" => "umulh",
                    "mulhi_i64" => "smulh",
                    _ => "mul",
                };
                self.line(&format!("    {insn} x0, x0, x1"));
            }
            "rotl64" | "rotr64" | "rotl32" | "rotr32" => {
                let (r, bits) = if name.ends_with("64") { ("x", 64) } else { ("w", 32) };
                let left = name.starts_with("rotl");
                if let Expr::Int(n) = arg(1) {
                    self.expr(arg(0));
                    let n = n.rem_euclid(bits);
                    let right = if left { (bits - n) % bits } else { n };
                    self.line(&format!("    ror {r}0, {r}0, #{right}"));
                } else {
                    self.operands_x0_x1(arg(0), arg(1));
                    if left {
                        self.line(&format!("    neg {r}1, {r}1"));
                    }
                    // The register form takes the amount mod the width; a `w` write zero-extends.
                    self.line(&format!("    ror {r}0, {r}0, {r}1"));
                }
            }
            "bswap64" => {
                self.expr(arg(0));
                self.line("    rev x0, x0");
            }
            "bswap32" => {
                self.expr(arg(0));
                self.line("    rev w0, w0");
            }
            "bswap16" => {
                self.expr(arg(0));
                self.line("    rev16 w0, w0");
                self.line("    and w0, w0, #0xffff");
            }
            "clz64" => {
                self.expr(arg(0));
                self.line("    clz x0, x0");
            }
            "ctz64" => {
                self.expr(arg(0));
                self.line("    rbit x0, x0");
                self.line("    clz x0, x0");
            }
            "popcount64" => {
                self.expr(arg(0));
                self.line("    fmov d0, x0");
                self.line("    cnt v0.8b, v0.8b");
                self.line("    addv b0, v0.8b");
                self.line("    fmov w0, s0");
            }
            "__money_add" | "__money_sub" => {
                self.operands_x0_x1(arg(0), arg(1));
                let insn = if name == "__money_add" { "adds" } else { "subs" };
                self.line(&format!("    {insn} x0, x0, x1"));
                self.money_overflow_trap("vc");
            }
            "__money_neg" => {
                self.expr(arg(0));
                self.line("    negs x0, x0");
                self.money_overflow_trap("vc");
            }
            "__money_mul" => {
                // The product fits exactly when its high half is the sign of its low half.
                self.operands_x0_x1(arg(0), arg(1));
                self.line("    smulh x2, x0, x1");
                self.line("    mul x0, x0, x1");
                self.line("    cmp x2, x0, asr #63");
                self.money_overflow_trap("eq");
            }
            "addc_u64" | "subb_u64" => {
                self.expr(arg(2));
                self.line("    str x0, [sp, #-16]!"); // push the carry in
                self.operands_x0_x1(arg(0), arg(1));
                self.line("    ldr x2, [sp], #16");
                if name == "addc_u64" {
                    // C = (c != 0): `cmp c, #1` leaves C set exactly when c >= 1 unsigned.
                    self.line("    cmp x2, #1");
                    self.line("    adcs x0, x0, x1");
                    self.line("    cset x0, cs");
                } else {
                    // aarch64's C is NOT-borrow: C = (c == 0), from `0 - c` borrowing iff c != 0.
                    self.line("    negs xzr, x2");
                    self.line("    sbcs x0, x0, x1");
                    self.line("    cset x0, cc"); // borrow out = C clear
                }
            }
            other => unreachable!("`{other}` is not an intrinsic"),
        }
    }

    /// Short-circuiting `&&`/`||`, leaving a 0/1 result in `x0`.
    fn logical(&mut self, op: &BinOp, l: &Expr, r: &Expr) {
        let short = self.fresh_label("sc");
        let end = self.fresh_label("scend");
        self.expr(l);
        self.line("    cmp x0, #0");
        match op {
            BinOp::And => self.line(&format!("    b.eq {short}")), // left false -> 0
            BinOp::Or => self.line(&format!("    b.ne {short}")),  // left true  -> 1
            _ => unreachable!(),
        }
        self.expr(r);
        self.line("    cmp x0, #0");
        self.line("    cset x0, ne");
        self.line(&format!("    b {end}"));
        self.line(&format!("{short}:"));
        match op {
            BinOp::And => self.line("    mov x0, #0"),
            BinOp::Or => self.line("    mov x0, #1"),
            _ => unreachable!(),
        }
        self.line(&format!("{end}:"));
    }

    fn if_else(&mut self, cond: &Expr, then_b: &Block, else_b: Option<&Block>) {
        let else_l = self.fresh_label("else");
        let end_l = self.fresh_label("end");
        self.expr(cond);
        self.line(&format!("    cbz x0, {else_l}")); // cond == 0 -> else
        self.block(then_b);
        self.line(&format!("    b {end_l}"));
        self.line(&format!("{else_l}:"));
        if let Some(eb) = else_b {
            self.block(eb);
        }
        self.line(&format!("{end_l}:"));
    }

    // ---- calls, builtins, strings -------------------------------------------------------

    /// A call. User functions use AAPCS64: integers in x0..x7, floats in d0..d7 (`s` for an
    /// `f32`), each class numbered on its own; the raw-memory builtins lower inline. There is no
    /// `extern` here, so no other C-ABI variant.
    fn call(&mut self, callee: &Expr, args: &[Arg]) {
        let Expr::Var(name) = callee else {
            super::unsupported(super::AARCH64, format!("calling `{}`", crate::ptrcheck::expr_as_written(callee)));
        };
        if self.fn_names.contains(name) {
            self.call_user(name, args);
            return;
        }
        if self.neon_call(name, args) {
            return;
        }
        // An arithmetic intrinsic: one instruction, never a call.
        if crate::intrinsics::lookup(name).is_some() {
            self.intrinsic(name, args);
            return;
        }
        if self.float_builtin(name, args) {
            return;
        }
        self.builtin(name, args);
    }

    /// A call of a user function (AAPCS64). Integers take x0..x7; floats (`s<n>` for an `f32`)
    /// and 128-bit vectors share v0..v7, numbered apart from the integers. What overflows its
    /// class's registers goes on the stack in argument order: 8 bytes for an integer or a float
    /// (an `f32` in the low 4), 16 at a 16-byte boundary for a vector. The result is in x0, d0
    /// (an `f32` one arrives as a single and is widened) or q0.
    fn call_user(&mut self, name: &str, args: &[Arg]) {
        #[derive(Clone, Copy)]
        enum Class {
            Int,
            Float(Fk),
            Vector,
        }
        let fsig = self.fsigs.get(name).cloned().unwrap_or_default();
        let vsig = self.vsigs.get(name).cloned().unwrap_or_default();
        // Evaluate each argument and stage it in 16 bytes (sp stays 16-aligned), so a later
        // argument's evaluation, which may itself call, cannot clobber one already placed.
        let mut classes = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            if vsig.params.get(i).copied().flatten().is_some() {
                self.neon_expr(&a.value);
                self.line("    str q0, [sp, #-16]!");
                classes.push(Class::Vector);
            } else if let Some(k) = fsig.params.get(i).copied().flatten() {
                self.foperand(&a.value, k);
                self.line("    str d0, [sp, #-16]!");
                classes.push(Class::Float(k.resolved()));
            } else {
                self.expr(&a.value);
                self.line("    str x0, [sp, #-16]!");
                classes.push(Class::Int);
            }
        }
        // Where each argument goes: Ok(register number) or Err(offset in the outgoing area).
        let (mut ni, mut nv, mut nsaa) = (0usize, 0usize, 0usize);
        let mut places = Vec::with_capacity(args.len());
        for c in &classes {
            let (n, size) = match c {
                Class::Int => (&mut ni, 8),
                Class::Float(_) => (&mut nv, 8),
                Class::Vector => (&mut nv, 16),
            };
            if *n < 8 {
                places.push(Ok(*n));
                *n += 1;
            } else {
                nsaa = nsaa.div_ceil(size) * size;
                places.push(Err(nsaa));
                nsaa += size;
            }
        }
        let n = args.len();
        if nsaa == 0 {
            // Everything fits the registers: pop the staged values straight into them.
            for i in (0..n).rev() {
                let Ok(r) = places[i] else { unreachable!("nothing goes on the stack") };
                match classes[i] {
                    Class::Int => self.line(&format!("    ldr x{r}, [sp], #16")),
                    Class::Vector => self.line(&format!("    ldr q{r}, [sp], #16")),
                    Class::Float(k) => {
                        self.line(&format!("    ldr d{r}, [sp], #16"));
                        if k == Fk::F32 {
                            self.line(&format!("    fcvt s{r}, d{r}"));
                        }
                    }
                }
            }
            self.line(&format!("    bl {}", msym(name)));
        } else {
            // Reserve a 16-aligned outgoing area below the staged values, fill it, then load the
            // registers. After the reservation, argument i is staged at [sp + area + (n-1-i)*16].
            let area = nsaa.div_ceil(16) * 16;
            self.sp_adjust("sub", area as i32);
            for i in 0..n {
                let src = area + (n - 1 - i) * 16;
                match (classes[i], places[i]) {
                    (Class::Int, Ok(r)) => self.line(&format!("    ldr x{r}, [sp, #{src}]")),
                    (Class::Int, Err(dst)) => {
                        self.line(&format!("    ldr x9, [sp, #{src}]"));
                        self.line(&format!("    str x9, [sp, #{dst}]"));
                    }
                    (Class::Vector, Ok(r)) => self.line(&format!("    ldr q{r}, [sp, #{src}]")),
                    (Class::Vector, Err(dst)) => {
                        self.line(&format!("    ldr q16, [sp, #{src}]"));
                        self.line(&format!("    str q16, [sp, #{dst}]"));
                    }
                    (Class::Float(k), place) => {
                        let r = place.unwrap_or(16);
                        self.line(&format!("    ldr d{r}, [sp, #{src}]"));
                        let w = if k == Fk::F32 {
                            self.line(&format!("    fcvt s{r}, d{r}"));
                            "s"
                        } else {
                            "d"
                        };
                        if let Err(dst) = place {
                            self.line(&format!("    str {w}{r}, [sp, #{dst}]"));
                        }
                    }
                }
            }
            self.line(&format!("    bl {}", msym(name)));
            self.sp_adjust("add", (area + n * 16) as i32);
        }
        if fsig.ret == Some(Fk::F32) {
            self.line("    fcvt d0, s0");
        }
    }

    /// The raw-memory and system builtins, inline.
    fn builtin(&mut self, name: &str, args: &[Arg]) {
        // Raw memory access: peek/poke a machine word or byte at a pointer held as an integer.
        match name {
            // A function value that holds no function was called (RFC-0030): the program stops.
            "__fn_unset" => {
                assert!(args.is_empty(), "__fn_unset takes no arguments");
                self.line("    brk #0xa4");
            }
            // The pointer bridge: a pointer and an integer are the same word, so both directions
            // are the identity on the value.
            "ptr_from_int" | "int_from_ptr" => {
                assert_eq!(args.len(), 1, "the pointer bridge takes one argument");
                self.expr(&args[0].value); // the word is already the result (x0)
            }
            "peek64" => {
                assert_eq!(args.len(), 1, "peek64 expects (ptr)");
                self.expr(&args[0].value);
                self.line("    ldr x0, [x0]");
            }
            "peek8" => {
                assert_eq!(args.len(), 1, "peek8 expects (ptr)");
                self.expr(&args[0].value);
                self.line("    ldrb w0, [x0]"); // zero-extends into x0
            }
            "poke64" => {
                assert_eq!(args.len(), 2, "poke64 expects (ptr, val)");
                self.expr(&args[0].value);
                self.line("    str x0, [sp, #-16]!"); // push ptr
                self.expr(&args[1].value); // val -> x0
                self.line("    ldr x1, [sp], #16"); // ptr -> x1
                self.line("    str x0, [x1]");
                self.line("    mov x0, #0"); // the poke yields unit
            }
            "poke8" => {
                assert_eq!(args.len(), 2, "poke8 expects (ptr, val)");
                self.expr(&args[0].value);
                self.line("    str x0, [sp, #-16]!"); // push ptr
                self.expr(&args[1].value); // val -> x0
                self.line("    ldr x1, [sp], #16"); // ptr -> x1
                self.line("    strb w0, [x1]");
                self.line("    mov x0, #0"); // the poke yields unit
            }
            "arena_tcb" => {
                assert!(args.is_empty(), "arena_tcb takes no arguments");
                self.line("    mov x0, x28"); // the reserved thread-local arena pointer
            }
            "peek32" => {
                assert_eq!(args.len(), 1, "peek32 expects (ptr)");
                self.expr(&args[0].value);
                self.line("    ldr w0, [x0]"); // 32-bit load, zero-extends into x0
            }
            "peek16" => {
                assert_eq!(args.len(), 1, "peek16 expects (ptr)");
                self.expr(&args[0].value);
                self.line("    ldrh w0, [x0]"); // 16-bit load, zero-extends
            }
            "poke32" => {
                assert_eq!(args.len(), 2, "poke32 expects (ptr, val)");
                self.expr(&args[0].value);
                self.line("    str x0, [sp, #-16]!"); // push ptr
                self.expr(&args[1].value); // val -> x0
                self.line("    ldr x1, [sp], #16"); // ptr -> x1
                self.line("    str w0, [x1]"); // store the low 32 bits
                self.line("    mov x0, #0");
            }
            "poke16" => {
                assert_eq!(args.len(), 2, "poke16 expects (ptr, val)");
                self.expr(&args[0].value);
                self.line("    str x0, [sp, #-16]!"); // push ptr
                self.expr(&args[1].value); // val -> x0
                self.line("    ldr x1, [sp], #16"); // ptr -> x1
                self.line("    strh w0, [x1]"); // store the low 16 bits
                self.line("    mov x0, #0");
            }
            // syscall(num, a1..a6) -> i64: a raw Linux syscall. aarch64 ABI: number in x8, args in
            // x0..x5, trap `svc #0`, result in x0. The kernel numbers are the aarch64 Linux ABI,
            // which is also what Android (a Linux kernel) uses, so this is correct on-device too.
            "syscall" => {
                let n = args.len();
                assert!((1..=7).contains(&n), "syscall expects 1 to 7 arguments, got {n}");
                // Stage every argument on the stack first (16 bytes each keeps sp 16-aligned), so
                // evaluating a later argument (which may itself call and clobber x0..) cannot
                // corrupt one already placed. Pad the missing trailing args with 0.
                for arg in args {
                    self.expr(&arg.value);
                    self.line("    str x0, [sp, #-16]!");
                }
                for _ in n..7 {
                    self.line("    mov x0, #0");
                    self.line("    str x0, [sp, #-16]!");
                }
                // Top of stack is a6 (last pushed), deepest is the number (first pushed). Pop into
                // a6->x5 .. a1->x0, then the number into x8.
                self.line("    ldr x5, [sp], #16"); // a6
                self.line("    ldr x4, [sp], #16"); // a5
                self.line("    ldr x3, [sp], #16"); // a4
                self.line("    ldr x2, [sp], #16"); // a3
                self.line("    ldr x1, [sp], #16"); // a2
                self.line("    ldr x0, [sp], #16"); // a1
                self.line("    ldr x8, [sp], #16"); // the syscall number
                self.line("    svc #0");
            }
            other => super::unsupported(super::AARCH64, format!("the call of `{other}`")),
        }
    }

    /// Interns a string literal, returning its `.rodata` label; equal contents share one label.
    fn intern_string(&mut self, s: &str) -> String {
        if let Some((label, _)) = self.strings.iter().find(|(_, t)| t == s) {
            return label.clone();
        }
        let label = format!(".Lstr{}", self.strings.len());
        self.strings.push((label.clone(), s.to_string()));
        label
    }

    // ---- data / section notes -----------------------------------------------------------

    /// Interned string literals as NUL-terminated read-only bytes. Every control byte is escaped
    /// (octal for the rest) so the assembler never sees a raw control character inside the quotes.
    fn emit_rodata(&mut self) {
        if self.strings.is_empty() {
            return;
        }
        let strings = std::mem::take(&mut self.strings);
        self.line(".section .rodata");
        self.line(".p2align 3");
        for (label, bytes) in &strings {
            let escaped: String = bytes
                .chars()
                .map(|c| match c {
                    '"' => "\\\"".to_string(),
                    '\\' => "\\\\".to_string(),
                    '\n' => "\\n".to_string(),
                    '\t' => "\\t".to_string(),
                    c if (c as u32) < 0x20 || c as u32 == 0x7F => format!("\\{:03o}", c as u32),
                    other => other.to_string(),
                })
                .collect();
            self.line(&format!("{label}:"));
            self.line(&format!("    .asciz \"{escaped}\""));
        }
    }

    fn emit_data(&mut self) {
        let data = std::mem::take(&mut self.global_data);
        let strs = std::mem::take(&mut self.global_str_data);
        let arrays = std::mem::take(&mut self.global_array_data);
        let bss = std::mem::take(&mut self.global_bss);
        if !data.is_empty() || !strs.is_empty() || !arrays.is_empty() {
            self.line(".data");
            self.line(".p2align 3");
            for (name, value) in data {
                self.line(&format!("{}: .quad {value}", msym(&name)));
            }
            // String globals: the word is the address of the interned rodata bytes.
            for (name, label) in strs {
                self.line(&format!("{}: .quad {label}", msym(&name)));
            }
            // Array tables: N words, padded with zeros past the listed elements (zeros are
            // reserved, not meaningful) so `NAME[i]` is in bounds for every i < N.
            for (name, words, n) in arrays {
                let mut cells: Vec<String> = words.iter().map(|w| w.to_string()).collect();
                while cells.len() < n {
                    cells.push("0".to_string());
                }
                self.line(&format!("{}: .quad {}", msym(&name), cells.join(", ")));
            }
        }
        // Uninitialized scratch buffers: zero-filled reservations, not stored words.
        if !bss.is_empty() {
            self.line(".bss");
            self.line(".p2align 3");
            for (name, bytes) in bss {
                self.line(&format!("{}: .skip {bytes}", msym(&name)));
            }
        }
    }

    fn emit_gnu_stack_note(&mut self) {
        // Mark the stack non-executable (Sond emits no trampolines). On the ARM family the
        // section-type letter is prefixed with `%` (on ARM `@` begins a comment), accepted by
        // both GNU as and the LLVM/NDK assembler.
        self.line(".section .note.GNU-stack,\"\",%progbits");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::testutil::parse_and_lower;

    // Lower real Sond source through the same pipeline sondc uses, then emit AArch64. The asm is
    // checked as text; `run_f` below also runs it where an ARM toolchain is configured.
    fn asm(src: &str) -> String {
        let (funcs, globals, _structs) = parse_and_lower(src, "shared");
        emit_shared_aarch64_g(&globals, &funcs)
    }

    #[test]
    fn emits_aapcs64_prologue_and_epilogue() {
        let a = asm("pub fn id(x: i64) -> i64 { x }");
        assert!(a.contains(".globl id"));
        assert!(a.contains("stp x29, x30, [sp, #-16]!"));
        assert!(a.contains("mov x29, sp"));
        assert!(a.contains("ldp x29, x30, [sp], #16"));
        assert!(a.contains("    ret"));
        // the param is spilled to its slot and read back from the frame pointer
        assert!(a.contains("stur x0, [x29, #-8]"));
        assert!(a.contains("ldur x0, [x29, #-8]"));
    }

    #[test]
    fn comparison_uses_cmp_and_cset_and_if_dispatches_with_cbz() {
        let a = asm("pub fn eq0(x: i64) -> i64 { if x == 0 { return 1 } 0 }");
        assert!(a.contains("cmp x0, x1"));
        assert!(a.contains("cset x0, eq"));
        assert!(a.contains("cbz x0,"));
    }

    #[test]
    fn module_constants_go_to_data_and_load_via_adrp() {
        let a = asm("let K: i64 = 7\npub fn k() -> i64 { K }");
        assert!(a.contains("adrp x0, K"));
        assert!(a.contains("ldr x0, [x0, #:lo12:K]"));
        assert!(a.contains("K: .quad 7"));
    }

    #[test]
    fn logical_and_short_circuits() {
        let a = asm("pub fn both(a: i64, b: i64) -> i64 { if a != 0 && b != 0 { return 1 } 0 }");
        assert!(a.contains("b.eq")); // left false -> skip the right, result 0
        assert!(a.contains("cset x0, ne"));
    }

    #[test]
    fn signed_less_than_uses_lt() {
        let a = asm("pub fn lt(a: i64, b: i64) -> i64 { if a < b { return 1 } 0 }");
        assert!(a.contains("cset x0, lt"));
    }

    #[test]
    fn marks_non_executable_stack_arm_style() {
        let a = asm("pub fn z() -> i64 { 0 }");
        assert!(a.contains(".note.GNU-stack,\"\",%progbits"));
    }

    #[test]
    fn private_functions_are_hidden_public_are_not() {
        let a = asm("fn helper() -> i64 { 1 }\npub fn p() -> i64 { 0 }");
        assert!(a.contains(".hidden helper"));
        assert!(!a.contains(".hidden p"));
    }

    #[test]
    fn a_message_priority_rule_with_module_constants_compiles() {
        // a small business rule: module constants, early returns, && and a signed comparison
        let src = "\
let PR_GREEN: i64 = 0\n\
let PR_YELLOW: i64 = 1\n\
let PR_RED: i64 = 2\n\
let PR_DAY: i64 = 86400\n\
pub fn msg_priority(handled: i64, from_customer: i64, urgent: i64, age_sec: i64) -> i64 {\n\
    if handled != 0 { return PR_GREEN }\n\
    if urgent != 0 { return PR_RED }\n\
    if from_customer != 0 && age_sec < PR_DAY { return PR_RED }\n\
    PR_YELLOW\n\
}";
        let a = asm(src);
        assert!(a.contains(".globl msg_priority"));
        assert!(a.contains("PR_DAY: .quad 86400"));
        assert!(a.contains("adrp x0, PR_RED"));
        assert!(a.contains("cset x0, lt")); // age_sec < PR_DAY, signed
        assert!(a.contains("ret"));
    }

    #[test]
    fn calls_a_function_with_the_aapcs64_integer_convention() {
        let a = asm("fn add3(a: i64, b: i64, c: i64) -> i64 { a + b + c }\npub fn f(x: i64) -> i64 { add3(x, 2, 3) }");
        assert!(a.contains("bl add3"), "branches to the callee:\n{a}");
        // Three integer args: x0, x1, x2 are loaded before the call.
        assert!(a.contains("ldr x0,") && a.contains("ldr x1,") && a.contains("ldr x2,"), "stages args into x0..x2:\n{a}");
    }

    #[test]
    fn lowers_peek8_poke8_and_poke64_builtins() {
        // The exact shape net.snd uses: a byte copy and a word store through raw pointers.
        let a = asm("unsafe\nstruct B { x: i64 }\npub fn rw(cstr: *B, out: *B) -> i64 { poke8(out, peek8(cstr))\npoke64(out, 0)\npeek8(cstr) }");
        assert!(a.contains("ldrb w0,"), "peek8 is a zero-extended byte load:\n{a}");
        assert!(a.contains("strb w0,"), "poke8 is a byte store:\n{a}");
        assert!(a.contains("str x0,") || a.contains("str x1,"), "poke64 is a word store:\n{a}");
    }

    #[test]
    fn interns_a_string_literal_in_rodata() {
        // As net.snd writes it: `let a: string = "GET "`, the local holds the address of the bytes.
        let a = asm("pub fn s() -> i64 { let a: string = \"GET \"\n0 }");
        assert!(a.contains(".section .rodata"), "strings go to rodata:\n{a}");
        assert!(a.contains(".asciz \"GET \""), "the literal's bytes are emitted:\n{a}");
        assert!(a.contains("adrp x0, .Lstr"), "the address is formed with adrp:\n{a}");
    }

    #[test]
    fn dot_utf8_yields_a_strings_byte_pointer() {
        // net.snd's shape: bind a literal, then use `a.utf8` as the bytes pointer. The frontend
        // constant-folds the binding, so `a.utf8` arrives as `Field(Str, "utf8")` and lowers to the
        // rodata address directly (adrp/add), not a slot load.
        let a = asm("pub fn p() -> i64 { let a: string = \"GET \"\na.utf8 }");
        assert!(a.contains(".asciz \"GET \""), "the literal's bytes are emitted:\n{a}");
        assert!(a.contains("adrp x0, .Lstr"), ".utf8 yields the rodata address:\n{a}");
        assert!(a.contains("add x0, x0, #:lo12:.Lstr"), "address completed with the low bits:\n{a}");
    }

    #[test]
    fn integer_global_initializers_are_const_folded() {
        // The networking stdlib writes its error codes as `let E = 0 - N` (a `Binary(Sub, 0, N)`,
        // NOT an `Int` literal), e.g. `let HCLI_ERR_DNS = 0 - 1`. collect_globals must fold the
        // constant integer expression, exactly as the x86-64 backend does, instead of hitting the
        // `non-integer global` todo!(). Covers negate, the `0 - N` idiom, and nested arithmetic.
        let a = asm(
            "let ERR: i64 = 0 - 1001\nlet SHIFT: i64 = 1 * 60 * 60\nlet NEG: i64 = -7\n\
             pub fn e() -> i64 { ERR }\npub fn s() -> i64 { SHIFT }\npub fn n() -> i64 { NEG }",
        );
        assert!(a.contains("ERR: .quad -1001"), "`0 - 1001` folds to -1001:\n{a}");
        assert!(a.contains("SHIFT: .quad 3600"), "`1 * 60 * 60` folds to 3600:\n{a}");
        assert!(a.contains("NEG: .quad -7"), "`-7` folds to -7:\n{a}");
    }

    #[test]
    fn string_and_word_array_globals_reach_rodata_and_data() {
        // dns.snd/tz.snd declare string globals (`let RESOLV_CONF_PATH: string = "..."`); the TLS
        // crypto declares word-array constant tables (`let K[n] = [..]`). Both must compile to
        // aarch64: a string global is a pointer to its rodata bytes; an array global is a .data
        // table whose NAME resolves to the base ADDRESS so `NAME[i]` indexes it.
        let a = asm(
            "let PATH: string = \"/etc/resolv.conf\"\nlet T: i64[3] = {10, 20, 30}\n\
             pub fn p() -> i64 { PATH.utf8 }\npub fn t() -> i64 { T[1] }",
        );
        assert!(a.contains(".asciz \"/etc/resolv.conf\""), "string bytes in rodata:\n{a}");
        assert!(a.contains("PATH: .quad .Lstr"), "the string global is a pointer to them:\n{a}");
        assert!(a.contains("T: .quad 10, 20, 30"), "the array is a word table in .data:\n{a}");
        assert!(
            a.contains("adrp x0, T") && a.contains("add x0, x0, #:lo12:T"),
            "the array name resolves to its base address (not a load):\n{a}"
        );
    }

    #[test]
    fn syscall_builtin_emits_svc_with_the_aarch64_abi() {
        // The net stack calls `syscall(SYS_x, a, b, ..)`. On aarch64 the number goes in x8, the
        // arguments in x0..x5, and the trap is `svc #0` (not x86's `syscall` instruction).
        let a = asm("unsafe\npub fn w(fd: i64, buf: i64, len: i64) -> i64 { syscall(64, fd, buf, len) }");
        assert!(a.contains("svc #0"), "the aarch64 syscall trap:\n{a}");
        assert!(a.contains("ldr x8,"), "the syscall number is loaded into x8:\n{a}");
        assert!(
            a.contains("ldr x0,") && a.contains("ldr x1,") && a.contains("ldr x2,"),
            "the first three arguments land in x0..x2:\n{a}"
        );
    }

    #[test]
    fn frame_slots_beyond_stur_reach_materialize_their_address() {
        // STUR/LDUR encode a signed 9-bit offset ([-256, 255]); a frame with enough locals pushes a
        // slot past -256, where the NDK assembler rejects `stur x0, [x29, #-432]`. Those accesses
        // must instead materialize the address (sub x9, x29, #off) and go through x9. A real HTTPS
        // function has dozens of locals, so this is not a corner case.
        let mut body = String::from("pub fn big() -> i64 {\n");
        for i in 0..60 {
            body.push_str(&format!("    let v{i} = {i}\n"));
        }
        body.push_str("    v59\n}\n");
        let a = asm(&body);
        // the near slots still use the compact unscaled form
        assert!(a.contains("stur x0, [x29, #-8]"), "near slot stays STUR:\n{}", &a[..600.min(a.len())]);
        // a far slot (-8*54 = -432, past -256) is addressed, not STUR'd past its range
        assert!(
            a.contains("sub x9, x29, #") && a.contains("str x0, [x9]"),
            "far slot materializes its address:\n{}",
            &a[a.len().saturating_sub(800)..]
        );
        assert!(!a.contains("stur x0, [x29, #-432]"), "no out-of-range STUR is emitted:\n{a}");
    }

    #[test]
    fn a_frame_larger_than_4095_bytes_splits_the_sp_adjustment() {
        // ADD/SUB immediate is 12-bit (optionally <<12); a frame over 4095 bytes cannot be reserved
        // in one `sub sp, sp, #imm`. It must split into the shifted high part plus the low part.
        let mut body = String::from("pub fn huge() -> i64 {\n");
        for i in 0..520 {
            body.push_str(&format!("    let v{i} = {i}\n"));
        }
        body.push_str("    v0\n}\n");
        let a = asm(&body);
        // 520 slots -> 4160 bytes, rounded to 4160: high part #1<<12 plus the remainder
        assert!(
            a.contains("sub sp, sp, #1, lsl #12"),
            "the frame reserve splits its immediate:\n{}",
            &a[..400.min(a.len())]
        );
    }

    #[test]
    fn symbols_that_collide_with_registers_are_mangled() {
        // SHA-256 names its helpers s0/S0 and its state H0..H7; these clash with the registers
        // s0..s31 and h0..h7 (the assembler ignores case), so a bare `bl s0` or a reference to `H0`
        // is read as a register and rejected. Such names are mangled at every site, case preserved
        // so s0 and S0 stay distinct, while a non-colliding name (every C-ABI export among them) is
        // left exactly as written.
        let a = asm(
            "fn s0(x: i64) -> i64 { x }\n\
             fn x0(y: i64) -> i64 { y }\n\
             let H0 = 7\n\
             pub fn api_go() -> i64 { s0(1) + x0(2) + H0 }",
        );
        assert!(a.contains("__sond_s0:"), "s0 is defined under its mangled name:\n{a}");
        assert!(a.contains("bl __sond_s0"), "s0 is called under its mangled name:\n{a}");
        assert!(a.contains("__sond_x0:") && a.contains("bl __sond_x0"), "x0 mangled both sides:\n{a}");
        assert!(a.contains("__sond_H0: .quad 7"), "the H0 data label is mangled:\n{a}");
        assert!(a.contains("#:lo12:__sond_H0"), "references to H0 agree on the mangled name:\n{a}");
        assert!(
            a.contains("api_go:") && !a.contains("__sond_api_go"),
            "a C-ABI export keeps its exact name:\n{a}"
        );
        assert!(!a.contains("\ns0:") && !a.contains("bl s0\n"), "no bare register name survives:\n{a}");
    }

    #[test]
    fn a_global_may_select_its_value_from_an_earlier_constant_global() {
        // The seam for syscall numbers: a marker constant plus an `if` selector folds to one branch
        // at compile time, so syscall-nums.snd can read `__target_aarch64__` and emit 198, not 41.
        let a = asm(
            "let MARK = 1\n\
             let SYS = if MARK == 1 { 198 } else { 41 }\n\
             pub fn f() -> i64 { SYS }",
        );
        assert!(a.contains("SYS: .quad 198"), "SYS folds to the taken branch:\n{a}");
        assert!(!a.contains(".quad 41"), "the untaken branch is not emitted:\n{a}");
    }

    #[test]
    fn more_than_eight_parameters_use_the_stack_both_sides() {
        // tls_connect takes 9 integer args: AAPCS64 passes the first 8 in x0..x7 and the 9th on the
        // stack. The (private) callee reads its 9th parameter from just above its frame record; the
        // caller reserves a 16-aligned block, places the 9th there, and tears it down after the call.
        let a = asm(
            "fn nine(a:i64,b:i64,c:i64,d:i64,e:i64,f:i64,g:i64,h:i64,i:i64) -> i64 { i }\n\
             pub fn use_it() -> i64 { nine(1,2,3,4,5,6,7,8,9) }",
        );
        assert!(
            a.contains("ldur x10, [x29, #16]"),
            "the callee reads its 9th parameter off the incoming stack:\n{a}"
        );
        assert!(a.contains("bl nine"), "the >8-arg call is emitted:\n{a}");
        assert!(
            a.contains("sub sp, sp, #16") && a.contains("add sp, sp, #"),
            "the caller reserves and tears down the outgoing stack-arg block:\n{a}"
        );
    }

    #[test]
    fn assignment_to_a_mutable_global_scalar_stores_to_its_word() {
        // `let mut H0 = 0` then `H0 = v` (the SHA hash state): the write stores back to the .data
        // word (adrp/str), not a frame slot, and the read loads it (adrp/ldr).
        let a = asm("let mut g = 0\npub fn f(v: i64) -> i64 { g = v; g }");
        assert!(
            a.contains("adrp x1, g") && a.contains("str x0, [x1, #:lo12:g]"),
            "the store writes the global word:\n{a}"
        );
        assert!(a.contains("ldr x0, [x0, #:lo12:g]"), "the read loads the global word:\n{a}");
    }

    #[test]
    fn indexed_assignment_stores_a_word_at_base_plus_index() {
        // `c[i] = v` on a buffer (the net code fills dns_pkt / resolv_buf this way): the address is
        // base + index*8 (word-scaled, matching the indexed read) and the value is stored there.
        let a = asm("pub fn f(c: i64[n], n: i64, i: i64 where 0 <= i && i < n, v: i64) { c[i] = v }");
        assert!(a.contains("lsl x0, x0, #3"), "the index is word-scaled:\n{a}");
        assert!(a.contains("str x0, [x1]"), "the value is stored at the computed address:\n{a}");
    }

    #[test]
    fn arena_tcb_reads_x28_and_shared_exports_seed_it() {
        // The heap allocator reaches its control block through arena_tcb(); on aarch64 the reserved
        // arena register is x28 (callee-saved, otherwise unused by this backend). A C-ABI --shared
        // export is entered from the host with x28 holding the host's value, so each pub boundary
        // saves it, seeds it to the static arena block, and restores it on return.
        let a = asm("pub fn f() -> i64 { arena_tcb() }");
        assert!(a.contains("mov x0, x28"), "arena_tcb() reads x28:\n{a}");
        assert!(a.contains("str x28, [sp, #-16]!"), "the boundary saves the host's x28:\n{a}");
        assert!(
            a.contains("adrp x28, sond_arena_tcb")
                && a.contains("add x28, x28, #:lo12:sond_arena_tcb"),
            "the boundary seeds x28 to the arena block:\n{a}"
        );
        assert!(a.contains("ldr x28, [sp], #16"), "the boundary restores x28:\n{a}");
        assert!(
            a.contains("sond_arena_tcb:") && a.contains(".skip 256"),
            "the arena control block is reserved whole (three words and the free-list heads):\n{a}"
        );
    }

    #[test]
    fn peek_and_poke_32_and_16_use_word_and_halfword_access() {
        // The net/crypto stack reads and writes 32- and 16-bit fields (sockaddr ports, DNS/TLS
        // length prefixes, crypto words). aarch64 loads zero-extend (ldr w / ldrh) and stores take
        // the low bits (str w / strh), matching the x86-64 movl/movzwq semantics.
        let a = asm("unsafe\nstruct B { x: i64 }\npub fn f(p: *B) -> i64 { poke32(p, 1); poke16(p, 2); peek32(p) + peek16(p) }");
        assert!(a.contains("ldr w0, [x0]"), "peek32 is a 32-bit zero-extending load:\n{a}");
        assert!(a.contains("ldrh w0, [x0]"), "peek16 is a 16-bit zero-extending load:\n{a}");
        assert!(a.contains("str w0, [x1]"), "poke32 stores the low 32 bits:\n{a}");
        assert!(a.contains("strh w0, [x1]"), "poke16 stores the low 16 bits:\n{a}");
    }

    #[test]
    fn uninitialized_word_buffer_globals_reach_bss_as_their_address() {
        // `let mut resolv_buf: i64[512]`, a scratch buffer with no initializer (dns_pkt, resolv_buf,
        // hcli_ts in the net stack), is a .bss reservation of N words (N*8 bytes). The name
        // resolves to its base ADDRESS (so `read_file(.., buf, ..)` and `buf[i]` see the buffer),
        // not a loaded word.
        let a = asm("let mut buf: i64[4]\npub fn f() -> i64 { buf[3] }");
        assert!(a.contains(".bss"), "the buffer lands in .bss:\n{a}");
        assert!(
            a.contains("buf:") && a.contains(".skip 32"),
            "32 bytes (4 words) are reserved:\n{a}"
        );
        assert!(
            a.contains("adrp x0, buf") && a.contains("add x0, x0, #:lo12:buf"),
            "the name is the base address, not a load:\n{a}"
        );
    }

    #[test]
    fn a_local_array_reserves_its_words_and_its_name_is_their_address() {
        // `let ts: i64[2]`: emitted as the scalar 0, peek64(ts) read address 0 and now_epoch faulted.
        let a = asm("unsafe\npub fn f() -> i64 { let ts: i64[2]\npoke64(ts + 8, 7)\npeek64(ts + 8) }");
        assert!(a.contains("sub sp, sp, #32"), "pointer slot + 2 words, 16-aligned:\n{a}");
        assert!(a.contains("sub x9, x29, #24"), "the name is the region's address:\n{a}");
        assert!(a.contains("mov x0, x9"), "and not the value 0:\n{a}");
    }

    #[test]
    fn a_byte_view_is_indexed_by_bytes() {
        // TLS builds the CertificateVerify content from `lbl[i]` over a `.utf8` byte view.
        let a = asm("pub fn f(v: u8[n], n: i64) -> i64 { if n > 0 { return v[0] }\n0 }");
        assert!(a.contains("ldrb w0, [x0]"), "byte load:\n{a}");
        assert!(!a.contains("lsl x0, x0, #3"), "no word scaling:\n{a}");
    }

    #[test]
    fn indexing_a_string_is_rejected_because_it_holds_bytes_not_code_points() {
        let refused = std::panic::catch_unwind(|| asm("pub fn f() -> i64 { let t: string = \"abc\"\nt[1] }"))
            .expect_err("indexing a string must be refused");
        let u = refused.downcast::<crate::codegen::Unsupported>().expect("refused as unsupported");
        assert_eq!(u.function.as_deref(), Some("f"));
        assert!(u.message().contains("indexing the string `t`"), "{}", u.message());
    }

    /// Assemble, link and RUN `f()` under qemu: text checks cannot see a silent miscompile. Needs
    /// SONDC_AARCH64_CC (an ARM64 cc that links a static executable) and SONDC_AARCH64_RUN (qemu);
    /// returns None when the host has neither, so the caller only has the text checks there.
    fn run_f(tag: &str, src: &str) -> Option<i64> {
        run_main(tag, src, "#include <stdio.h>\nlong f(void);\nint main(void){printf(\"%ld\\n\",f());return 0;}\n")
    }

    /// `run_f` with a C `main` of the caller's, which prints one integer.
    fn run_main(tag: &str, src: &str, main_c: &str) -> Option<i64> {
        let cc = std::env::var("SONDC_AARCH64_CC").ok().filter(|v| !v.is_empty())?;
        let qemu = std::env::var("SONDC_AARCH64_RUN").ok().filter(|v| !v.is_empty())?;
        let scratch = crate::scratch::Scratch::new(&format!("a64-{tag}"));
        let dir = scratch.path();
        std::fs::write(dir.join("f.s"), asm(src)).unwrap();
        std::fs::write(dir.join("m.c"), main_c).unwrap();
        let ok = std::process::Command::new(&cc)
            .current_dir(dir)
            .args(["-static", "f.s", "m.c", "-o", "t"])
            .status()
            .unwrap();
        assert!(ok.success(), "assembling {tag}");
        let out = std::process::Command::new(&qemu).arg(dir.join("t")).output().unwrap();
        assert!(out.status.success(), "{tag} crashed: {:?}", out.status);
        Some(String::from_utf8(out.stdout).unwrap().trim().parse().unwrap())
    }

    #[test]
    fn local_arrays_run_correctly() {
        for (tag, src, want) in [
            ("rw", "unsafe\npub fn f() -> i64 { let a: i64[2]\npoke64(a, 40)\npoke64(a + 8, 2)\npeek64(a) + a[1] }", 42),
            ("list", "pub fn f() -> i64 { let a: i64[3] = {10, 20, 12}\na[0] + a[1] + a[2] }", 42),
            ("two", "pub fn f() -> i64 { let a: i64[4]\nlet b: i64[4]\na[3] = 40\nb[0] = 1\nb[3] = 1\na[3] + b[0] + b[3] }", 42),
            ("callee", "unsafe\nfn fill(p: i64) -> i64 { poke64(p + 24, 42)\n0 }\npub fn f() -> i64 { let x = 1\nlet a: i64[4]\nfill(a)\na[3] * x }", 42),
            ("loop", "pub fn f() -> i64 { let mut s = 0\nlet mut i = 0\nfor i < 4 { let a: i64[2]\na[0] = i\na[1] = 9\ns = s + a[0] + a[1]\ni = i + 1 }\ns }", 42),
            ("branch", "pub fn f() -> i64 { if 1 == 1 { let a: i64[2]\na[1] = 42\nreturn a[1] } else { let b: i64[9]\nb[8] = 1\nreturn b[8] }\n0 }", 42),
            ("samename", "pub fn f() -> i64 { let k = 40\nif k == 40 { let a: i64[8]\na[7] = 2\nreturn a[7] + k } else { let a: i64[1]\na[0] = 1\nreturn a[0] }\n0 }", 42),
            ("bytes", "pub fn f() -> i64 { let t: string = \"abcdefgh*\"\nlet b = t.utf8\nb[8] }", 42),
            ("i32view", "fn g(v: i32[n], n: i64) -> i64 { if n > 2 { v[1] = 0 - 5\nv[2] = 47\nreturn v[1] + v[2] }\n0 }\npub fn f() -> i64 { let a: i64[2]\na[0] = 0 - 1\na[1] = 0 - 1\ng(a, 4) }", 42),
            ("reserve", "pub fn f() -> i64 { let a: u8[4]\nlet b: u8[4]\nlet z = a[0] + a[3]\na[3] = 300\nb[0] = 1\nz + a[3] + b[0] - 3 }", 42),
            ("reserven", "fn g(n: i64) -> i64 requires { n >= 0 && n <= 16 } { let a: i32[n]\nif n > 8 { a[8] = 0 - 7\nreturn a[0] + a[8] + 49 }\n0 }\npub fn f() -> i64 { g(9) }", 42),
            ("reservelist", "pub fn f() -> i64 { let a: u16[3] = {1, 2, 65539}\na[0] + a[1] + a[2] + 36 }", 42),
            ("reservebig", "pub fn f() -> i64 { let a: u8[60000]\nlet b: u8[8]\na[59999] = 40\nb[0] = 2\na[59999] + b[0] }", 42),
            ("reservezero", "fn g(n: i64) -> i64 requires { n >= 0 && n <= 8 } { let a: u8[8]\na[0] = 42\nlet b: u8[n]\nlet c: u8[8]\nc[0] = 1\na[0] }\npub fn f() -> i64 { g(0) }", 42),
            ("bigframe", "pub fn f() -> i64 { let a: i64[1000]\nlet b: i64[1000]\na[0] = 20\na[999] = 20\nb[0] = 1\nb[999] = 1\na[0] + a[999] + b[0] + b[999] }", 42),
            ("recur", "fn r(n: i64) -> i64 { let a: i64[2]\na[0] = n\nif n > 0 { r(n - 1) }\na[0] }\npub fn f() -> i64 { r(42) }", 42),
        ] {
            if let Some(got) = run_f(tag, src) {
                assert_eq!(got, want, "{tag}");
            }
        }
    }

    #[test]
    fn division_and_remainder_trap_on_zero_and_on_overflow() {
        // sdiv answers 0 for x/0 and MIN for MIN/-1; the x86-64 backend dies on both.
        for op in ["/", "%"] {
            let a = asm(&format!("pub fn d(x: i64, y: i64) -> i64 {{ x {op} y }}"));
            assert!(a.contains("cbz x1, .Ltrap"), "{a}");
            assert!(a.contains("cmn x1, #1"), "{a}");
            assert_eq!(a.matches("brk #1").count(), 1, "{a}");
        }
        assert!(!asm("pub fn s(x: i64, y: i64) -> i64 { x + y }").contains("brk #1"));
    }

    #[test]
    fn a_let_inside_an_if_used_as_a_value_has_its_slot() {
        let a = asm("pub fn f(x: i64) -> i64 { let y = if x > 0 { let z = x + 1\n z * 2 } else { 0 }\n y }");
        assert!(a.contains("stur x0, [x29, #-16]") && a.contains("stur x0, [x29, #-24]"), "{a}");
    }

    #[test]
    fn a_frame_beyond_the_reach_of_stur_is_still_addressed() {
        let lets: String = (0..40).map(|i| format!("let v{i} = x + {i}\n")).collect();
        let a = asm(&format!("pub fn f(x: i64) -> i64 {{ {lets} v39 }}"));
        for line in a.lines().filter(|l| l.contains("ur x") && l.contains("[x29, #-")) {
            let off: i32 = line.split("#-").nth(1).unwrap().trim_end_matches(']').parse().unwrap();
            assert!(off <= 256, "{line}");
        }
    }


    #[test]
    fn contracts_are_checked_on_entry_and_at_the_exit() {
        let a = asm("pub fn f(x: i64) -> (r: i64) requires { x > 0\n x < 9 } { x }");
        assert_eq!(a.matches("brk #1").count(), 2, "{a}");
        assert!(a.find("brk #1").unwrap() < a.find(".Lret").unwrap(), "{a}");
        let a = asm("pub fn f(x: i64) -> (r: i64) ensures { r == x } { x }");
        let exit = a.find(".Lret").unwrap();
        assert!(a[exit..].contains("stur x0, [x29, #-16]"), "{a}");
        assert!(a[exit..].find("brk #1").unwrap() < a[exit..].find("    ret\n").unwrap(), "{a}");
        assert!(a[exit..].contains("ldur x0, [x29, #-16]\n    mov sp, x29"), "{a}");
    }

    // ---- floating point ----------------------------------------------------------------

    /// Each program's `f()` must produce `want`, both as emitted text (`needles`) and, where the
    /// toolchain is configured, when it runs under qemu.
    fn float_case(tag: &str, src: &str, needles: &[&str], want: i64) {
        let a = asm(src);
        for n in needles {
            assert!(a.contains(n), "{tag}: `{n}` is missing:\n{a}");
        }
        if let Some(got) = run_f(tag, src) {
            assert_eq!(got, want, "{tag}:\n{a}");
        }
    }

    #[test]
    fn an_f64_literal_and_local_live_in_d0_and_in_the_frame() {
        float_case(
            "flocal",
            "pub fn f() -> i64 { let x: f64 = 2.5\n(x * 4.0) as i64 }",
            &["stur d0, [x29, #-8]", "ldur d0, [x29, #-8]", "fmov d0, x0", "fcvtzs x0, d0"],
            10,
        );
    }

    #[test]
    fn f64_arithmetic_uses_the_fp_instructions() {
        float_case(
            "farith",
            "fn g(a: f64, b: f64) -> f64 { (a + b) * (a - b) / b }\n\
             pub fn f() -> i64 { (g(3.5, 0.5) * 100.0) as i64 }",
            &["fadd d0, d0, d1", "fsub d0, d0, d1", "fmul d0, d0, d1", "fdiv d0, d0, d1"],
            2400,
        );
    }

    #[test]
    fn f64_comparisons_use_fcmp_and_the_ordered_conditions() {
        let src = "fn c(a: f64, b: f64) -> i64 { let mut k = 0\n\
                   if a < b { k = k + 1 }\nif a <= b { k = k + 10 }\nif a > b { k = k + 100 }\n\
                   if a >= b { k = k + 1000 }\nif a == b { k = k + 10000 }\nif a != b { k = k + 100000 }\nk }\n\
                   pub fn f() -> i64 { c(1.5, 2.5) * 3 + c(2.5, 2.5) * 2 + c(3.5, 2.5) }";
        float_case(
            "fcmp",
            src,
            &["fcmp d0, d1", "cset x0, mi", "cset x0, ls", "cset x0, gt", "cset x0, ge"],
            // a<b: 100011; a==b: 11010; a>b: 101100
            100011 * 3 + 11010 * 2 + 101100,
        );
    }

    #[test]
    fn unary_minus_on_a_float_is_fneg() {
        float_case(
            "fneg",
            "pub fn f() -> i64 { let x = 1.25\nlet y = -x\n(y * 8.0) as i64 }",
            &["fneg d0, d0"],
            -10,
        );
    }

    #[test]
    fn integers_and_f64_convert_both_ways() {
        float_case(
            "fconv",
            "fn h(n: i64) -> i64 { let x = n as f64\n((x / 4.0) * 3.0) as i64 }\n\
             pub fn f() -> i64 { h(10) + (0.0 - 7.9) as i64 }",
            &["scvtf d0, x0", "fcvtzs x0, d0"],
            // 10/4*3 = 7.5 -> 7; -7.9 truncates toward zero to -7
            0,
        );
    }

    #[test]
    fn f32_arithmetic_is_single_precision() {
        // 2^24 + 1 is not a single: in f32 the sum rounds back to 2^24, in f64 it would not.
        float_case(
            "f32",
            "fn addf(a: f32, b: f32) -> f32 { a + b }\n\
             pub fn f() -> i64 { let a: f32 = 16777216.0\nlet b: f32 = 1.0\n\
             let c: f32 = a * b + b\n(addf(c, b) - a) as i64 + (c - a) as i64 * 100 }",
            &["fadd s0, s0, s1", "fmul s0, s0, s1", "fcvt d0, s0", "fcvt s0, d0"],
            0,
        );
    }

    #[test]
    fn floats_pass_and_return_in_the_vector_registers() {
        // AAPCS64 numbers the two classes apart: a -> d0, n -> x0, b -> d1.
        let src = "fn mix(a: f64, n: i64, b: f64) -> f64 { a * (n as f64) + b }\n\
                   pub fn f() -> i64 { (mix(1.5, 4, 0.25) * 4.0) as i64 }";
        float_case(
            "fcall",
            src,
            &["stur d0, [x29, #-8]", "stur x0, [x29, #-16]", "stur d1, [x29, #-24]", "ldr d1, [sp], #16", "ldr d0, [sp], #16", "ldr x0, [sp], #16", "bl mix"],
            25,
        );
    }

    #[test]
    fn a_float_accumulates_in_a_loop() {
        float_case(
            "floop",
            "pub fn f() -> i64 { let mut s = 0.0\nlet mut i = 0\nfor i < 10 { s = s + 0.5 * (i as f64)\ni = i + 1 }\n(s * 2.0) as i64 }",
            &["fadd d0, d0, d1"],
            45,
        );
    }

    #[test]
    fn peekf_and_pokef_move_doubles_and_singles() {
        // a[0] = 2.5 (f64), a[+8] holds 1.25 as a single: (2.5 + 1.25) * 4 = 15.
        float_case(
            "fmem",
            "unsafe\npub fn f() -> i64 { let a: i64[4]\npokef64(a, 2.5)\npokef32(a + 8, 1.25)\n\
             let x = peekf64(a)\nlet y = peekf32(a + 8)\n((x + y) * 4.0) as i64 }",
            &["str d0, [x1]", "ldr d0, [x0]", "str s0, [x1]", "ldr s0, [x0]"],
            15,
        );
        // Two adjacent singles stay independent.
        float_case(
            "fmem32",
            "unsafe\npub fn f() -> i64 { let a: i64[2]\npokef32(a, 1.5)\npokef32(a + 4, 2.5)\n\
             ((peekf32(a) + peekf32(a + 4)) * 2.0) as i64 }",
            &["str s0, [x1]"],
            8,
        );
    }

    #[test]
    fn a_dereference_of_a_float_pointer_reads_and_writes_it() {
        float_case(
            "fderef",
            "unsafe\npub fn f() -> i64 { let buf: f64[4]\nlet p: *f64 = ptr_of(buf)\n*p = 2.5\n\
             let q: *f64 = p + 1\n*q = *p * 2.0\nlet w: f32[2]\nlet s: *f32 = ptr_of(w)\n*s = 0.75\n\
             (*q * 10.0 + *s * 4.0) as i64 }",
            &["ldr d0, [x0]", "str d0, [x1]", "ldr s0, [x0]", "str s0, [x1]"],
            53,
        );
    }

    #[test]
    fn float_views_are_indexed_by_their_element_width() {
        float_case(
            "fview",
            "fn sum(v: f64[n], n: i64) -> f64 { let mut s = 0.0\nlet mut i = 0\nfor i < n { s = s + v[i]\ni = i + 1 }\ns }\n\
             pub fn f() -> i64 { let a: f64[4] = {0.5, 1.5, 2.5, 3.5}\na[1] = a[1] * 2.0\n\
             let w: f32[3]\nw[0] = 0.25\nw[2] = 0.5\n((sum(a, 4) + w[0] + w[1] + w[2]) * 4.0) as i64 }",
            &["lsl x0, x0, #3", "lsl x0, x0, #2", "ldr d0, [x0]", "str d0, [x1]", "ldr s0, [x0]", "str s0, [x1]"],
            // (0.5 + 3.0 + 2.5 + 3.5 + 0.25 + 0 + 0.5) * 4
            41,
        );
    }

    #[test]
    fn an_f64_module_constant_is_its_bits_in_data() {
        float_case(
            "fglobal",
            "let HALF: f64 = 0.5\npub fn f() -> i64 { (HALF * 84.0) as i64 }",
            &[&format!("HALF: .quad {}", 0.5f64.to_bits() as i64), "ldr d0, [x0, #:lo12:HALF]"],
            42,
        );
    }

    #[test]
    fn the_float_remainder_is_fmod_with_the_sign_of_the_dividend() {
        // 1e17 % 3 is 1 exactly; `a - trunc(a / b) * b` would answer 4 (a / b is rounded).
        float_case(
            "fmod",
            "fn m(a: f64, b: f64) -> f64 { a % b }\n\
             fn mf(a: f32, b: f32) -> f32 { a % b }\n\
             pub fn f() -> i64 { (m(7.5, 2.0) * 10.0) as i64 + (m(0.0 - 7.5, 2.0) * 10.0) as i64 * 100 +\n\
             (m(7.5, 0.0 - 2.0) * 10.0) as i64 * 10000 + m(100000000000000000.0, 3.0) as i64 * 1000000 +\n\
             (mf(7.5, 2.0) * 10.0) as i64 * 100000000 + (7.5 % 2 * 10.0) as i64 * 10000000000 }",
            &["bl sond_fmod", "sond_fmod:"],
            151501148515,
        );
    }

    const TEN: &str = "a0: f64, a1: f64, a2: f64, a3: f64, a4: f64, a5: f64, a6: f64, a7: f64, a8: f64, a9: f64";
    const TEN_BODY: &str = "{ a0 + a1 + a2 + a3 + a4 + a5 + a6 + a7 + a8 * 100.0 + a9 * 10000.0 }";
    const MIXED: &str = "fn mixed(i0: i64, f0: f64, i1: i64, f1: f64, i2: i64, f2: f64, i3: i64, f3: f64, \
                         i4: i64, f4: f64, i5: i64, f5: f64, i6: i64, f6: f64, i7: i64, f7: f64, \
                         i8: i64, f8: f64, i9: i64, f9: f64) -> f64 {\n\
                         ((i0 + i1 + i2 + i3 + i4 + i5 + i6 + i7) as f64) + f0 + f1 + f2 + f3 + f4 + f5 + f6 + f7 +\n\
                         (i8 as f64) * 1000.0 + f8 * 100000.0 + (i9 as f64) * 10000000.0 + f9 * 1000000000.0 }\n";

    #[test]
    fn floats_beyond_the_eighth_go_on_the_stack_in_8_byte_slots() {
        let tenf = TEN.replace("f64", "f32");
        float_case(
            "fstack",
            &format!(
                "fn ten({TEN}) -> f64 {TEN_BODY}\nfn tenf({tenf}) -> f32 {TEN_BODY}\n\
                 pub fn f() -> i64 {{ ten(1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 3.0) as i64 +\n\
                 tenf(1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 3.0) as i64 * 100000 }}"
            ),
            &["ldur d16, [x29, #16]", "ldur d16, [x29, #24]", "str d16, [sp, #8]", "ldur s16, [x29, #24]", "str s16, [sp, #8]"],
            30208 + 30208 * 100000,
        );
    }

    #[test]
    fn integers_and_floats_beyond_the_registers_share_the_stack_in_argument_order() {
        // x0..7 and d0..7 hold i0..i7 and f0..f7; i8, f8, i9, f9 follow on the stack.
        float_case(
            "fmixstack",
            &format!(
                "{MIXED}pub fn f() -> i64 {{ mixed(1, 1.0, 1, 1.0, 1, 1.0, 1, 1.0, 1, 1.0, 1, 1.0, 1, 1.0, 1, 1.0, 2, 3.0, 4, 5.0) as i64 }}"
            ),
            &["ldur x10, [x29, #16]", "ldur d16, [x29, #24]", "ldur x10, [x29, #32]", "ldur d16, [x29, #40]"],
            5040302016,
        );
    }

    #[test]
    fn a_c_caller_passes_floats_on_the_stack_the_way_the_export_reads_them() {
        // gcc is the caller here, so this pins the export's side of AAPCS64 to the real one.
        let tenf = TEN.replace("f64", "f32");
        let src = format!("pub fn tenf({tenf}) -> f32 {TEN_BODY}\npub {MIXED}");
        let main_c = "#include <stdio.h>\n\
            float tenf(float,float,float,float,float,float,float,float,float,float);\n\
            double mixed(long,double,long,double,long,double,long,double,long,double,\n\
                         long,double,long,double,long,double,long,double,long,double);\n\
            int main(void){ printf(\"%ld\\n\", (long)tenf(1,1,1,1,1,1,1,1,2,3) +\n\
              (long)mixed(1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,2,3,4,5) * 100000); return 0; }\n";
        let a = asm(&src);
        assert!(a.contains("ldur s16, [x29, #40]"), "an export reads above the saved x28:\n{a}");
        if let Some(got) = run_main("fcstack", &src, main_c) {
            assert_eq!(got, 30208 + 5040302016 * 100000, "{a}");
        }
    }

    #[test]
    fn floats_and_vectors_share_the_vector_registers_in_order() {
        // vf: v -> q0, a -> d1, n -> x0, b -> s2. vh: x -> d0, v -> q1.
        float_case(
            "fvec",
            "fn vf(v: u32x4, a: f64, n: i64, b: f32) -> f64 { (vlane(v, 1) as f64) * a + (n as f64) + b }\n\
             fn vg(v: u32x4, s: f32) -> f32 { (vlane(v, 0) as f32) + s }\n\
             fn vh(x: f64, v: u32x4) -> u32x4 { if x > 1.0 { v + v } else { v } }\n\
             pub fn f() -> i64 { (vf(u32x4(1, 7, 3, 4), 0.5, 10, 0.25) * 4.0) as i64 +\n\
             (vg(u32x4(5, 0, 0, 0), 0.5) * 2.0) as i64 * 100 + vlane(vh(2.5, u32x4(1, 2, 3, 4)), 3) * 10000 }",
            &["fcvt d2, s2", "fcvt s2, d2", "ldr d1, [sp], #16", "ldr q1, [sp], #16"],
            55 + 1100 + 80000,
        );
    }
}

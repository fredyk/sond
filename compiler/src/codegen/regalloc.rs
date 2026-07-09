// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Register allocation over a function's emitted x86-64 text.
//!
//! The backend lowers the AST straight to AT&T text with an accumulator scheme: every value
//! passes through `%rax`, every local lives in an `N(%rbp)` frame slot, and an expression
//! temporary is a virtual register `%vtN`. There is no other IR, so this pass allocates over
//! that text, treating each frame slot of a scalar local and each `%vtN` as a virtual register:
//!
//! 1. Parse the function into instructions, each with the registers and virtual registers it
//!    uses and defines (explicit operands plus the implicit ones: `divq` reads and writes `%rdx`,
//!    `call` clobbers every caller-saved register, `syscall` writes `%rcx` and `%r11`, ...).
//! 2. Global liveness over the control-flow graph the labels and jumps spell out.
//! 3. An interference graph (Chaitin: a definition interferes with everything live after it,
//!    a copy excepted), priority-ordered greedy colouring by use count weighted 10x per loop
//!    nesting level, with copy preferences so a parameter can stay in the register it arrived
//!    in and a temporary in the one it was computed in.
//! 4. Rewrite: a coloured slot or temporary becomes its register; an uncoloured slot stays in
//!    memory; an uncoloured temporary gets a frame slot of its own. Callee-saved registers the
//!    function now writes are saved below the frame on entry and restored before teardown.
//!
//! Soundness is by refusal, not by cleverness. A slot is promoted only if EVERY access to it is
//! a whole 8-byte operand of an instruction the pass models, no `lea` takes its address and no
//! other frame access overlaps its bytes. Promotion is off for the whole function on any
//! instruction the pass does not know, a bare `%rbp` handed elsewhere (the debugger reads frames
//! through it), an indirect jump, a jump out of the function, or inline `asm`. Off, temporaries
//! are still lowered to frame slots, so the output is always assemblable.

use std::collections::{HashMap, HashSet};

/// Whether frame slots may be promoted to registers (temporaries are always lowered).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Promote {
    Yes,
    No,
}

/// The line the backend emits before user inline assembly: promotion stops at it.
pub(crate) const ASM_MARKER: &str = "# sond:asm";

/// The line the backend emits when the function returns a value in `%rdx` too (a two-word
/// struct in RAX:RDX). Without it, `ret` reads only `%rax`, and `%rdx` is free up to the return.
pub(crate) const RET_RDX_MARKER: &str = "# sond:ret %rdx";

const RAX: usize = 0;
const RCX: usize = 1;
const RDX: usize = 2;
const RBX: usize = 3;
const RSP: usize = 4;
const RBP: usize = 5;
const RSI: usize = 6;
const RDI: usize = 7;
const R8: usize = 8;
const R9: usize = 9;
const R10: usize = 10;
const R11: usize = 11;
const NPHYS: usize = 16;

const NAMES64: [&str; 16] = [
    "%rax", "%rcx", "%rdx", "%rbx", "%rsp", "%rbp", "%rsi", "%rdi", "%r8", "%r9", "%r10", "%r11",
    "%r12", "%r13", "%r14", "%r15",
];

/// The registers a virtual register may be given, in order of preference: caller-saved first
/// (free to use), then callee-saved (one save and restore per call). `%rcx` and `%rdx` come
/// last among the caller-saved: they are free between the instructions that use them
/// implicitly (a variable shift's `%cl`, `div`/`mul`/`cqto`'s `%rdx`, `syscall`'s `%rcx`), and
/// the interference graph keeps a value out of them across those. `%rax` is the accumulator,
/// `%rsp`/`%rbp` the frame, `%r15` the arena pointer.
const ALLOCATABLE: [usize; 12] = [RSI, RDI, R8, R9, R10, R11, RCX, RDX, RBX, 12, 13, 14];
const CALLEE_SAVED: [usize; 4] = [RBX, 12, 13, 14];
const CALLER_SAVED: [usize; 9] = [RAX, RCX, RDX, RSI, RDI, R8, R9, R10, R11];

/// A general-purpose register operand: its index and its width in bits.
fn gpr(name: &str) -> Option<(usize, u32)> {
    let n = name.strip_prefix('%')?;
    let legacy = |base: &str| -> Option<usize> {
        Some(match base {
            "a" => RAX,
            "c" => RCX,
            "d" => RDX,
            "b" => RBX,
            _ => return None,
        })
    };
    let idx_of = |s: &str| -> Option<usize> {
        Some(match s {
            "sp" => RSP,
            "bp" => RBP,
            "si" => RSI,
            "di" => RDI,
            _ => return None,
        })
    };
    // r8..r15 and their d/w/b forms.
    if let Some(rest) = n.strip_prefix('r')
        && rest.starts_with(|c: char| c.is_ascii_digit())
    {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let num: usize = digits.parse().ok()?;
        if !(8..=15).contains(&num) {
            return None;
        }
        let w = match &rest[digits.len()..] {
            "" => 64,
            "d" => 32,
            "w" => 16,
            "b" => 8,
            _ => return None,
        };
        return Some((num, w));
    }
    if n.len() == 3 && (n.starts_with('r') || n.starts_with('e')) {
        let w = if n.starts_with('r') { 64 } else { 32 };
        let mid = &n[1..];
        if let Some(b) = mid.strip_suffix('x').and_then(legacy) {
            return Some((b, w));
        }
        return idx_of(mid).map(|i| (i, w));
    }
    if n.len() == 2 {
        if let Some(b) = n.strip_suffix('x').and_then(legacy) {
            return Some((b, 16));
        }
        if let Some(b) = n.strip_suffix('l').and_then(legacy) {
            return Some((b, 8));
        }
        if let Some(b) = n.strip_suffix('h').and_then(legacy) {
            return Some((b, 8));
        }
        return idx_of(n).map(|i| (i, 16));
    }
    if n.len() == 3 && n.ends_with('l') {
        return idx_of(&n[..2]).map(|i| (i, 8));
    }
    None
}

/// The general-purpose registers named inside a memory operand (base and index).
fn mem_regs(op: &str) -> Vec<usize> {
    let Some(open) = op.find('(') else {
        return Vec::new();
    };
    op[open + 1..]
        .trim_end_matches(')')
        .split(',')
        .filter_map(|p| gpr(p.trim()).map(|(i, _)| i))
        .collect()
}

/// `N(%rbp)` with a literal integer displacement.
fn rbp_slot(op: &str) -> Option<i32> {
    op.strip_suffix("(%rbp)")?.parse().ok()
}

fn temp_id(op: &str) -> Option<u32> {
    op.strip_prefix("%vt")?.parse().ok()
}

fn split_operands(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    Use,
    Def,
    UseDef,
    /// Not accessed: the operand of `lea` (only its address registers are read) or a label.
    Addr,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Flow {
    Normal,
    Jmp,
    Jcc,
    Exit,
    Call,
}

pub(crate) struct Sem {
    pub(crate) roles: Vec<Role>,
    pub(crate) imp_use: Vec<usize>,
    pub(crate) imp_def: Vec<usize>,
    pub(crate) flow: Flow,
}

fn sem(roles: &[Role]) -> Sem {
    Sem { roles: roles.to_vec(), imp_use: vec![], imp_def: vec![], flow: Flow::Normal }
}

/// Strips one of the AT&T size suffixes when what remains is in `bases`.
fn base_of<'a>(m: &'a str, bases: &[&str]) -> Option<&'a str> {
    for suf in ["q", "l", "w", "b"] {
        if let Some(b) = m.strip_suffix(suf)
            && bases.contains(&b)
        {
            return Some(b);
        }
    }
    None
}

/// What an instruction reads, writes and where control goes next; `None` for one this pass does
/// not model, which turns promotion off.
pub(crate) fn semantics(prefix: Option<&str>, m: &str, ops: &[String]) -> Option<Sem> {
    use Role::*;
    let n = ops.len();
    if let Some(p) = prefix {
        return match (p, m) {
            ("rep", "movsb" | "movsq" | "movsl" | "movsw") => Some(Sem {
                roles: vec![],
                imp_use: vec![RCX, RSI, RDI],
                imp_def: vec![RCX, RSI, RDI],
                flow: Flow::Normal,
            }),
            ("rep", "stosb" | "stosq" | "stosl" | "stosw") => Some(Sem {
                roles: vec![],
                imp_use: vec![RAX, RCX, RDI],
                imp_def: vec![RCX, RDI],
                flow: Flow::Normal,
            }),
            ("lock", _) => semantics(None, m, ops),
            _ => None,
        };
    }
    let s = match m {
        "movq" | "movl" | "movw" | "movb" | "movabsq" | "movzbq" | "movzwq" | "movsbq"
        | "movswq" | "movslq" | "movzbl" | "movzwl" | "movsbl" | "movswl" | "movsd" | "movss"
        | "movd" | "cvtsi2sdq" | "cvtsi2sd" | "cvttsd2si" | "cvttsd2siq" | "cvtss2sd"
        | "cvtsd2ss" | "lzcntq" | "tzcntq" | "popcntq" | "inb" | "inw" | "inl"
            if n == 2 =>
        {
            sem(&[Use, Def])
        }
        "leaq" | "leal" if n == 2 => sem(&[Addr, Def]),
        "addsd" | "subsd" | "mulsd" | "divsd" | "xorpd" | "bsrq" | "bsfq" if n == 2 => {
            sem(&[Use, UseDef])
        }
        "ucomisd" | "outb" | "outw" | "outl" if n == 2 => sem(&[Use, Use]),
        "cqto" | "cqo" if n == 0 => Sem { imp_use: vec![RAX], imp_def: vec![RDX], ..sem(&[]) },
        "cltq" if n == 0 => Sem { imp_use: vec![RAX], imp_def: vec![RAX], ..sem(&[]) },
        "mulq" | "imulq" if n == 1 => {
            Sem { imp_use: vec![RAX], imp_def: vec![RAX, RDX], ..sem(&[Use]) }
        }
        "divq" | "idivq" if n == 1 => {
            Sem { imp_use: vec![RAX, RDX], imp_def: vec![RAX, RDX], ..sem(&[Use]) }
        }
        "imulq" if n == 3 => sem(&[Use, Use, Def]),
        "imulq" | "imull" if n == 2 => sem(&[Use, UseDef]),
        "cmpxchgq" | "cmpxchgl" if n == 2 => {
            Sem { imp_use: vec![RAX], imp_def: vec![RAX], ..sem(&[Use, UseDef]) }
        }
        "xaddq" | "xchgq" if n == 2 => sem(&[UseDef, UseDef]),
        "pushq" if n == 1 => sem(&[Use]),
        "popq" if n == 1 => sem(&[Def]),
        "lidt" | "lgdt" if n == 1 => sem(&[Use]),
        "jmp" if n == 1 => {
            if ops[0].starts_with('*') {
                return None;
            }
            Sem { flow: Flow::Jmp, ..sem(&[Addr]) }
        }
        "call" if n == 1 => {
            let role = if ops[0].starts_with('*') { Use } else { Addr };
            Sem {
                roles: vec![role],
                imp_use: vec![RDI, RSI, RDX, RCX, R8, R9, RAX],
                imp_def: CALLER_SAVED.to_vec(),
                flow: Flow::Call,
            }
        }
        "ret" | "iretq" if n == 0 => {
            Sem { imp_use: vec![RAX, RDX], flow: Flow::Exit, ..sem(&[]) }
        }
        "ud2" if n == 0 => Sem { flow: Flow::Exit, ..sem(&[]) },
        "syscall" if n == 0 => Sem {
            imp_use: vec![RAX, RDI, RSI, RDX, R10, R8, R9],
            imp_def: vec![RAX, RCX, R11],
            ..sem(&[])
        },
        "rdtsc" if n == 0 => Sem { imp_def: vec![RAX, RDX], ..sem(&[]) },
        "cpuid" if n == 0 => Sem {
            imp_use: vec![RAX, RCX],
            imp_def: vec![RAX, RBX, RCX, RDX],
            ..sem(&[])
        },
        "hlt" | "cli" | "sti" | "cld" | "nop" | "pause" | "mfence" | "lfence" | "sfence"
            if n == 0 =>
        {
            sem(&[])
        }
        _ => {
            if m.starts_with('j') && n == 1 {
                if ops[0].starts_with('*') {
                    return None;
                }
                return Some(Sem { flow: Flow::Jcc, ..sem(&[Addr]) });
            }
            if m.starts_with("set") && n == 1 {
                return Some(sem(&[UseDef]));
            }
            if m.starts_with("cmov") && n == 2 {
                return Some(sem(&[Use, UseDef]));
            }
            if base_of(m, &["add", "sub", "and", "or", "xor", "adc", "sbb", "shl", "sal", "shr", "sar", "rol", "ror"]).is_some()
                && n == 2
            {
                // `xor %r, %r` zeroes: it defines %r without reading it.
                if base_of(m, &["xor"]).is_some() && ops[0] == ops[1] {
                    return Some(sem(&[Addr, Def]));
                }
                return Some(sem(&[Use, UseDef]));
            }
            // A one-operand shift or rotate shifts by 1.
            if base_of(m, &["shl", "sal", "shr", "sar", "rol", "ror"]).is_some() && n == 1 {
                return Some(sem(&[UseDef]));
            }
            if base_of(m, &["cmp", "test", "bt"]).is_some() && n == 2 {
                return Some(sem(&[Use, Use]));
            }
            if base_of(m, &["neg", "not", "inc", "dec", "bswap"]).is_some() && n == 1 {
                return Some(sem(&[UseDef]));
            }
            return vector_roles(m, ops).map(|r| sem(&r));
        }
    };
    Some(s)
}

/// A vector register operand: physical (`%xmm3`, `%ymm3`) or virtual (`%vx3`, `%vy3`, placed
/// by `vecalloc` after this pass).
pub(crate) fn is_vector_reg(op: &str) -> bool {
    ["%xmm", "%ymm", "%vx", "%vy"].iter().any(|p| op.starts_with(p))
}

/// The operand roles of a vector instruction (SSE2..SSE4.2 and their VEX forms, AVX2), the one
/// table both allocators read: this pass for the general registers and addresses in it, and
/// `vecalloc` for the vector registers. `None` for anything else.
///
/// Legacy SSE is destructive (`paddd S, D` is `D = D + S`: the last operand is read and
/// written); VEX takes a separate destination (`vpaddd S2, S1, D`: only written). A register
/// combined with itself to make a constant (`pxor X, X` = 0, `pcmpeqd X, X` = all ones) does not
/// read it.
pub(crate) fn vector_roles(m: &str, ops: &[String]) -> Option<Vec<Role>> {
    use Role::*;
    let n = ops.len();
    const SSE_2OP: &[&str] = &[
        "paddb", "paddw", "paddd", "paddq", "psubb", "psubw", "psubd", "psubq", "pmullw",
        "pmulld", "pmulhw", "pmulhuw", "pmuludq", "pand", "pandn", "por", "pxor", "pcmpeqb",
        "pcmpeqw", "pcmpeqd", "pcmpeqq", "pcmpgtb", "pcmpgtw", "pcmpgtd", "pcmpgtq", "punpcklbw",
        "punpcklwd", "punpckldq", "punpcklqdq", "punpckhbw", "punpckhwd", "punpckhdq",
        "punpckhqdq", "pshufb", "psllw", "pslld", "psllq", "psrlw", "psrld", "psrlq", "psraw",
        "psrad", "pslldq", "psrldq",
    ];
    const SSE_MOVES: &[&str] = &["movdqa", "movdqu", "movaps", "movups"];
    const SSE_IMM3: &[&str] = &["pshufd", "pshuflw", "pshufhw", "pextrb", "pextrw", "pextrd", "pextrq"];
    const SSE_IMM_MERGE: &[&str] = &["palignr", "pinsrb", "pinsrw", "pinsrd", "pinsrq", "pblendw"];
    let zero_idiom = |base: &str| matches!(base, "pxor" | "pcmpeqb" | "pcmpeqw" | "pcmpeqd" | "pcmpeqq");
    if m == "vzeroupper" && n == 0 {
        return Some(vec![]);
    }
    if SSE_MOVES.contains(&m) && n == 2 {
        return Some(vec![Use, Def]);
    }
    if SSE_2OP.contains(&m) && n == 2 {
        if zero_idiom(m) && ops[0] == ops[1] {
            return Some(vec![Addr, Def]);
        }
        return Some(vec![Use, UseDef]);
    }
    if SSE_IMM3.contains(&m) && n == 3 {
        return Some(vec![Use, Use, Def]);
    }
    if SSE_IMM_MERGE.contains(&m) && n == 3 {
        return Some(vec![Use, Use, UseDef]);
    }
    // VEX: every operand read, the last one written.
    let base = m.strip_prefix('v')?;
    let vex_only = [
        "movd", "movq", "permq", "permd", "perm2i128", "inserti128", "extracti128", "pbroadcastb",
        "pbroadcastw", "pbroadcastd", "pbroadcastq",
    ];
    let known = SSE_MOVES.contains(&base)
        || SSE_2OP.contains(&base)
        || SSE_IMM3.contains(&base)
        || SSE_IMM_MERGE.contains(&base)
        || vex_only.contains(&base);
    if !known || n < 2 {
        return None;
    }
    if zero_idiom(base) && n == 3 && ops[0] == ops[1] {
        return Some(vec![Addr, Addr, Def]);
    }
    let mut r = vec![Use; n];
    r[n - 1] = Def;
    Some(r)
}

/// Whether a slot may be an operand of this mnemonic and still be replaced by a 64-bit
/// register: the instruction must read or write exactly its 8 bytes.
fn takes_whole_word(prefix: Option<&str>, m: &str) -> bool {
    if prefix.is_some() {
        return false;
    }
    matches!(
        m,
        "movq" | "addq" | "subq" | "andq" | "orq" | "xorq" | "adcq" | "sbbq" | "imulq" | "cmpq"
            | "testq" | "negq" | "notq" | "incq" | "decq" | "shlq" | "salq" | "shrq" | "sarq"
            | "rolq" | "rorq" | "pushq" | "popq" | "xchgq" | "lzcntq" | "tzcntq" | "popcntq"
            | "bsrq" | "bsfq" | "mulq" | "divq" | "idivq"
    ) || (m.starts_with("cmov") && m.ends_with('q'))
}

pub(crate) enum Line {
    Label(String),
    Insn { prefix: Option<String>, mnem: String, ops: Vec<String> },
    Other,
}

pub(crate) fn parse_line(l: &str) -> Line {
    let t = l.trim();
    if t.is_empty() || t.starts_with('.') && !t.ends_with(':') || t.starts_with('#') {
        return Line::Other;
    }
    if !l.starts_with(' ') && t.ends_with(':') {
        return Line::Label(t.trim_end_matches(':').to_string());
    }
    let mut words = t.splitn(2, char::is_whitespace);
    let mut mnem = words.next().unwrap_or("").to_string();
    let mut rest = words.next().unwrap_or("").trim().to_string();
    let mut prefix = None;
    if matches!(mnem.as_str(), "rep" | "lock" | "repe" | "repne") {
        prefix = Some(mnem);
        let mut w = rest.splitn(2, char::is_whitespace);
        mnem = w.next().unwrap_or("").to_string();
        rest = w.next().unwrap_or("").trim().to_string();
    }
    Line::Insn { prefix, mnem, ops: split_operands(&rest) }
}

pub(crate) fn render(prefix: &Option<String>, mnem: &str, ops: &[String]) -> String {
    let p = prefix.as_ref().map(|p| format!("{p} ")).unwrap_or_default();
    if ops.is_empty() {
        format!("    {p}{mnem}")
    } else {
        format!("    {p}{mnem} {}", ops.join(", "))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum VKey {
    Temp(u32),
    Slot(i32),
}

/// A fixed-size bitset over phys registers + virtual registers.
#[derive(Clone, PartialEq, Eq)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Self {
        Bits(vec![0; n.div_ceil(64)])
    }
    fn set(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }
    fn get(&self, i: usize) -> bool {
        self.0[i / 64] >> (i % 64) & 1 == 1
    }
    fn clear(&mut self, i: usize) {
        self.0[i / 64] &= !(1 << (i % 64));
    }
    fn or(&mut self, o: &Bits) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            let n = *a | *b;
            changed |= n != *a;
            *a = n;
        }
        changed
    }
    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &bits)| {
            (0..64).filter(move |b| bits >> b & 1 == 1).map(move |b| w * 64 + b)
        })
    }
}

/// Allocates registers for one function's text (from its `.text` line through its `ret`).
/// `candidates` are the frame offsets of its scalar locals and parameters, the only slots that
/// may be promoted.
pub(crate) fn allocate(text: &str, candidates: &HashSet<i32>, promote: Promote) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let parsed: Vec<Line> = lines.iter().map(|l| parse_line(l)).collect();
    let Some(rbp_line) = lines.iter().position(|l| l.trim() == "movq %rsp, %rbp") else {
        assert!(!text.contains("%vt"), "regalloc: a function with temporaries and no frame");
        return text.to_string();
    };
    // The whole reservation below %rbp: a frame over a page is reserved one `subq` per page, each
    // followed by a probe store, so the frame is the sum of those `subq`s, not the first one alone.
    // The spill slots go below all of it. `frame_line` is the last `subq`; `reserved_before` is what
    // the `subq`s before it reserve.
    let (frame, frame_line, reserved_before) = {
        let mut total = 0i32;
        let mut before = 0i32;
        let mut last = None;
        let mut i = rbp_line + 1;
        while let Some(t) = lines.get(i).map(|l| l.trim()) {
            if let Some(v) = t
                .strip_prefix("subq $")
                .and_then(|r| r.strip_suffix(", %rsp"))
                .and_then(|n| n.parse::<i32>().ok())
            {
                before = total;
                total += v;
                last = Some(i);
            } else if t != "movq $0, (%rsp)" {
                break;
            }
            i += 1;
        }
        (total, last, before)
    };

    let mut can_promote = promote == Promote::Yes;
    let labels: HashMap<&str, usize> = parsed
        .iter()
        .enumerate()
        .filter_map(|(i, l)| match l {
            Line::Label(n) => Some((n.as_str(), i)),
            _ => None,
        })
        .collect();
    // Which candidate slots stay eligible, and does anything forbid promotion outright?
    let mut ineligible: HashSet<i32> = HashSet::new();
    let mut other_frame_refs: Vec<i32> = Vec::new();
    for (i, l) in parsed.iter().enumerate() {
        match l {
            Line::Other => {
                let t = lines[i].trim();
                let harmless = t.is_empty()
                    || t == ".text"
                    || t.starts_with(".globl")
                    || t.starts_with(".p2align")
                    || t.starts_with(".type")
                    || t.starts_with(".size")
                    || (t.starts_with('#') && t != ASM_MARKER);
                if !harmless {
                    can_promote = false;
                }
            }
            Line::Label(_) => {}
            Line::Insn { prefix, mnem, ops } => {
                let Some(s) = semantics(prefix.as_deref(), mnem, ops) else {
                    can_promote = false;
                    continue;
                };
                if matches!(s.flow, Flow::Jmp | Flow::Jcc) && !labels.contains_key(ops[0].as_str())
                {
                    can_promote = false;
                }
                let t = lines[i].trim();
                let frame_setup = matches!(
                    t,
                    "pushq %rbp" | "movq %rsp, %rbp" | "movq %rbp, %rsp" | "popq %rbp"
                );
                for (k, op) in ops.iter().enumerate() {
                    if let Some(off) = rbp_slot(op) {
                        let whole = takes_whole_word(prefix.as_deref(), mnem)
                            && s.roles.get(k) != Some(&Role::Addr);
                        if candidates.contains(&off) && whole {
                            continue;
                        }
                        ineligible.insert(off);
                        other_frame_refs.push(off);
                    } else if op.contains("%rbp") && !frame_setup {
                        can_promote = false;
                    }
                }
            }
        }
    }
    // A non-slot frame access overlapping a candidate's 8 bytes (a byte store inside it).
    for &r in &other_frame_refs {
        for &c in candidates {
            if r < c + 8 && c < r + 8 {
                ineligible.insert(c);
            }
        }
    }

    // Virtual registers: every temporary, plus the eligible slots when promoting.
    let mut vkeys: Vec<VKey> = Vec::new();
    let mut vindex: HashMap<VKey, usize> = HashMap::new();
    let key_of = |op: &str| -> Option<VKey> {
        if let Some(t) = temp_id(op) {
            return Some(VKey::Temp(t));
        }
        let off = rbp_slot(op)?;
        (can_promote && candidates.contains(&off) && !ineligible.contains(&off))
            .then_some(VKey::Slot(off))
    };
    for l in &parsed {
        if let Line::Insn { ops, .. } = l {
            for op in ops {
                if let Some(k) = key_of(op)
                    && !vindex.contains_key(&k)
                {
                    vindex.insert(k, vkeys.len());
                    vkeys.push(k);
                }
            }
        }
    }

    let mut assign: HashMap<VKey, usize> = HashMap::new();
    if can_promote && !vkeys.is_empty() {
        let ret_rdx = lines.iter().any(|l| l.trim() == RET_RDX_MARKER);
        assign = color(&parsed, &labels, &vkeys, &vindex, &key_of, ret_rdx);
    }

    // Callee-saved registers now written, and temporaries left without a register: frame slots.
    let mut saves: Vec<usize> = CALLEE_SAVED
        .iter()
        .copied()
        .filter(|r| assign.values().any(|a| a == r))
        .collect();
    saves.sort();
    let mut next = frame;
    let mut save_slots = Vec::new();
    for &r in &saves {
        next += 8;
        save_slots.push((r, -next));
    }
    let mut temp_slot: HashMap<VKey, i32> = HashMap::new();
    for k in &vkeys {
        if matches!(k, VKey::Temp(_)) && !assign.contains_key(k) {
            next += 8;
            temp_slot.insert(*k, -next);
        }
    }
    let new_frame = (next + 15) & !15;

    let mut out = String::with_capacity(text.len());
    for (i, l) in lines.iter().enumerate() {
        if Some(i) == frame_line {
            out.push_str(&reserve_below(new_frame - reserved_before));
            for (r, off) in &save_slots {
                out.push_str(&format!("    movq {}, {off}(%rbp)\n", NAMES64[*r]));
            }
            continue;
        }
        if l.trim() == "movq %rbp, %rsp" {
            for (r, off) in &save_slots {
                out.push_str(&format!("    movq {off}(%rbp), {}\n", NAMES64[*r]));
            }
        }
        match &parsed[i] {
            Line::Insn { prefix, mnem, ops } => {
                let mut changed = false;
                let new_ops: Vec<String> = ops
                    .iter()
                    .map(|op| match key_of(op) {
                        Some(k) => {
                            changed = true;
                            match (assign.get(&k), temp_slot.get(&k)) {
                                (Some(r), _) => NAMES64[*r].to_string(),
                                (None, Some(off)) => format!("{off}(%rbp)"),
                                (None, None) => op.clone(),
                            }
                        }
                        None => op.clone(),
                    })
                    .collect();
                if changed {
                    if mnem == "movq" && new_ops.len() == 2 && new_ops[0] == new_ops[1] {
                        continue; // a move to itself: the copy was coalesced away
                    }
                    out.push_str(&render(prefix, mnem, &new_ops));
                } else {
                    out.push_str(l);
                }
            }
            _ => out.push_str(l),
        }
        out.push('\n');
        if i == rbp_line && frame_line.is_none() && new_frame > 0 {
            out.push_str(&reserve_below(new_frame));
            for (r, off) in &save_slots {
                out.push_str(&format!("    movq {}, {off}(%rbp)\n", NAMES64[*r]));
            }
        }
    }
    out
}

/// The instructions that reserve `bytes` below the current `%rsp`, a page at a time with a probe store
/// on each page, as the code generator's own prologue does: a reservation over a page is never jumped
/// over by a later store.
fn reserve_below(bytes: i32) -> String {
    let mut out = String::new();
    let mut left = bytes;
    while left > 4096 {
        out.push_str("    subq $4096, %rsp\n    movq $0, (%rsp)\n");
        left -= 4096;
    }
    if left > 0 {
        out.push_str(&format!("    subq ${left}, %rsp\n"));
    }
    out
}

/// One instruction of the function with what it reads and writes (bit indexes: the physical
/// registers first, then the virtual registers), where control goes next and, for a
/// register-to-register `movq`, the copy it is.
struct Insn {
    line: usize,
    uses: Vec<usize>,
    defs: Vec<usize>,
    flow: Flow,
    target: Option<usize>,
    copy: Option<(usize, usize)>,
}

/// The function's instructions and the registers live into and out of each.
struct Analysis {
    insns: Vec<Insn>,
    live_in: Vec<Bits>,
    live_out: Vec<Bits>,
}

/// Builds the instructions (every one must have `semantics`, every jump an internal label) and
/// solves backward liveness to a fixed point. `vreg` maps an operand that is a virtual register
/// to its bit index. With `exits_read_all`, a return reads the return registers and every
/// callee-saved one, which is what a rewrite of the final text must assume; the
/// allocator itself runs before any callee-saved register is in use, and must not.
fn analyse(
    parsed: &[Line],
    labels: &HashMap<&str, usize>,
    nbits: usize,
    vreg: &dyn Fn(&str) -> Option<usize>,
    exits_read_all: bool,
    ret_rdx: bool,
) -> Analysis {
    let var_of = |op: &str| -> Option<(usize, u32)> {
        if let Some(v) = vreg(op) {
            return Some((v, 64));
        }
        gpr(op).filter(|(r, _)| *r != RSP && *r != RBP)
    };
    let mut insns: Vec<Insn> = Vec::new();
    let mut line_to_insn: HashMap<usize, usize> = HashMap::new();
    for (li, l) in parsed.iter().enumerate() {
        let Line::Insn { prefix, mnem, ops } = l else {
            continue;
        };
        let s = semantics(prefix.as_deref(), mnem, ops).expect("checked before the analysis");
        let mut uses = s.imp_use.clone();
        if exits_read_all && s.flow == Flow::Exit {
            // `ret` hands back the return registers and the caller's callee-saved ones; an
            // interrupt return (and a trap) must leave every register as it found it.
            uses = if mnem == "ret" {
                vec![RAX, RBX, RSP, RBP, 12, 13, 14, 15]
            } else {
                (0..NPHYS).collect()
            };
        }
        if mnem == "ret" {
            uses.retain(|&r| r != RDX);
            if ret_rdx {
                uses.push(RDX);
            }
        }
        let mut defs = s.imp_def.clone();
        for (k, op) in ops.iter().enumerate() {
            let op = op.trim_start_matches('*');
            let role = s.roles.get(k).copied().unwrap_or(Role::Use);
            if op.contains('(') && vreg(op).is_none() {
                uses.extend(mem_regs(op).into_iter().filter(|r| *r != RSP && *r != RBP));
                continue;
            }
            let Some((v, w)) = var_of(op) else {
                continue;
            };
            match role {
                Role::Use => uses.push(v),
                // A write of 8 or 16 bits keeps the rest of the register: it reads it too.
                Role::Def if w < 32 => {
                    uses.push(v);
                    defs.push(v);
                }
                Role::Def => defs.push(v),
                Role::UseDef => {
                    uses.push(v);
                    defs.push(v);
                }
                Role::Addr => {}
            }
        }
        let copy = if mnem == "movq" && prefix.is_none() && ops.len() == 2 {
            match (var_of(&ops[0]), var_of(&ops[1])) {
                (Some((a, 64)), Some((b, 64))) => Some((a, b)),
                _ => None,
            }
        } else {
            None
        };
        line_to_insn.insert(li, insns.len());
        insns.push(Insn { line: li, uses, defs, flow: s.flow, target: None, copy });
    }
    let n = insns.len();
    // A label resolves to the first instruction after it (or the end).
    let label_insn = |li: usize| -> usize {
        (li..parsed.len()).find_map(|j| line_to_insn.get(&j).copied()).unwrap_or(n)
    };
    for ins in insns.iter_mut() {
        if matches!(ins.flow, Flow::Jmp | Flow::Jcc)
            && let Line::Insn { ops, .. } = &parsed[ins.line]
        {
            ins.target = Some(label_insn(labels[ops[0].as_str()]));
        }
    }
    let succs: Vec<Vec<usize>> = insns
        .iter()
        .enumerate()
        .map(|(i, ins)| {
            let v = match ins.flow {
                Flow::Normal | Flow::Call => vec![i + 1],
                Flow::Jmp => vec![ins.target.unwrap()],
                Flow::Jcc => vec![ins.target.unwrap(), i + 1],
                Flow::Exit => vec![],
            };
            v.into_iter().filter(|&s| s < n).collect()
        })
        .collect();
    let mut live_in = vec![Bits::new(nbits); n];
    let mut live_out = vec![Bits::new(nbits); n];
    loop {
        let mut changed = false;
        for i in (0..n).rev() {
            let mut out = Bits::new(nbits);
            for &s in &succs[i] {
                out.or(&live_in[s]);
            }
            let mut inn = out.clone();
            for &d in &insns[i].defs {
                inn.clear(d);
            }
            for &u in &insns[i].uses {
                inn.set(u);
            }
            if inn != live_in[i] {
                live_in[i] = inn;
                changed = true;
            }
            live_out[i] = out;
        }
        if !changed {
            break;
        }
    }
    Analysis { insns, live_in, live_out }
}

/// Liveness, interference and colouring; returns the register given to each virtual register
/// that got one.
fn color(
    parsed: &[Line],
    labels: &HashMap<&str, usize>,
    vkeys: &[VKey],
    vindex: &HashMap<VKey, usize>,
    key_of: &dyn Fn(&str) -> Option<VKey>,
    ret_rdx: bool,
) -> HashMap<VKey, usize> {
    let nbits = NPHYS + vkeys.len();
    let vreg = |op: &str| key_of(op).map(|k| NPHYS + vindex[&k]);
    let Analysis { insns, live_in, live_out } = analyse(parsed, labels, nbits, &vreg, false, ret_rdx);
    let n = insns.len();

    // Loop depth from back edges, for the spill weights.
    let mut depth = vec![0u32; n];
    for (j, ins) in insns.iter().enumerate() {
        if let Some(t) = ins.target
            && t <= j
        {
            for d in depth.iter_mut().take(j + 1).skip(t) {
                *d += 1;
            }
        }
    }

    let nv = vkeys.len();
    let mut adj = vec![Bits::new(nv); nv];
    let mut phys_forbid = vec![0u32; nv];
    let mut weight = vec![0f64; nv];
    let mut prefs: Vec<Vec<usize>> = vec![Vec::new(); nv];
    for (i, ins) in insns.iter().enumerate() {
        let w = 10f64.powi(depth[i].min(6) as i32);
        for &v in ins.uses.iter().chain(&ins.defs) {
            if v >= NPHYS {
                weight[v - NPHYS] += w;
            }
        }
        if let Some((a, b)) = ins.copy {
            if a >= NPHYS {
                prefs[a - NPHYS].push(b);
            }
            if b >= NPHYS {
                prefs[b - NPHYS].push(a);
            }
        }
        for &d in &ins.defs {
            for x in live_out[i].iter() {
                if x == d || ins.copy.is_some_and(|(src, dst)| dst == d && src == x) {
                    continue;
                }
                match (d >= NPHYS, x >= NPHYS) {
                    (true, true) => {
                        adj[d - NPHYS].set(x - NPHYS);
                        adj[x - NPHYS].set(d - NPHYS);
                    }
                    (true, false) => phys_forbid[d - NPHYS] |= 1 << x,
                    (false, true) => phys_forbid[x - NPHYS] |= 1 << d,
                    (false, false) => {}
                }
            }
        }
    }
    // A value live on entry (read before any write here) must not share a register with an
    // incoming argument it might be clobbering: forbid every register live on entry.
    if n > 0 {
        let entry: Vec<usize> = live_in[0].iter().collect();
        for &v in entry.iter().filter(|&&v| v >= NPHYS) {
            for &p in entry.iter().filter(|&&p| p < NPHYS) {
                phys_forbid[v - NPHYS] |= 1 << p;
            }
        }
    }

    // Chaitin-Briggs: simplify (set aside a value with fewer neighbours than registers it may
    // take: it will always find one), and when none is left, set aside the cheapest to spill,
    // use weight per neighbour: a long-lived value crossing many others frees a register over
    // its whole range, a short temporary frees almost nothing. Then colour in reverse order,
    // optimistically: a value set aside as a spill candidate still gets a register when its
    // neighbours left one.
    let regs_for = |v: usize| {
        ALLOCATABLE.iter().filter(|&&r| phys_forbid[v] >> r & 1 == 0).count()
    };
    let k: Vec<usize> = (0..nv).map(regs_for).collect();
    let nbrs: Vec<Vec<usize>> = adj.iter().map(|b| b.iter().collect()).collect();
    let mut deg: Vec<usize> = nbrs.iter().map(|n| n.len()).collect();
    let mut removed = vec![false; nv];
    let mut stack: Vec<usize> = Vec::with_capacity(nv);
    let mut low: Vec<usize> = (0..nv).filter(|&v| deg[v] < k[v]).collect();
    let mut spill_order: Vec<usize> = (0..nv).collect();
    let cost = |v: usize| weight[v] / (deg[v] as f64 + 1.0);
    spill_order.sort_by(|&a, &b| cost(a).partial_cmp(&cost(b)).unwrap().then(b.cmp(&a)));
    let mut next_spill = 0;
    while stack.len() < nv {
        let v = loop {
            match low.pop() {
                Some(v) if !removed[v] => break v,
                Some(_) => continue,
                None => {
                    while removed[spill_order[next_spill]] {
                        next_spill += 1;
                    }
                    break spill_order[next_spill];
                }
            }
        };
        removed[v] = true;
        stack.push(v);
        for &u in &nbrs[v] {
            if !removed[u] {
                deg[u] -= 1;
                if deg[u] + 1 == k[u] {
                    low.push(u);
                }
            }
        }
    }
    let mut reg_of: Vec<Option<usize>> = vec![None; nv];
    while let Some(v) = stack.pop() {
        let mut forbid = phys_forbid[v];
        for &u in &nbrs[v] {
            if let Some(r) = reg_of[u] {
                forbid |= 1 << r;
            }
        }
        let ok = |r: usize| ALLOCATABLE.contains(&r) && forbid >> r & 1 == 0;
        let pref = prefs[v].iter().find_map(|&p| {
            let r = if p >= NPHYS { reg_of[p - NPHYS]? } else { p };
            ok(r).then_some(r)
        });
        reg_of[v] = pref.or_else(|| ALLOCATABLE.iter().copied().find(|&r| ok(r)));
    }
    vkeys
        .iter()
        .enumerate()
        .filter_map(|(i, k)| reg_of[i].map(|r| (*k, r)))
        .collect()
}

/// Whether the analysis can see everything the function does: every line is an instruction it
/// models, a label, or a harmless directive, and every jump stays inside the function.
fn fully_modelled(lines: &[&str], parsed: &[Line], labels: &HashMap<&str, usize>) -> bool {
    parsed.iter().zip(lines).all(|(l, text)| match l {
        Line::Label(_) => true,
        Line::Other => {
            let t = text.trim();
            t.is_empty()
                || t == ".text"
                || t.starts_with(".globl")
                || t.starts_with(".p2align")
                || t.starts_with(".type")
                || t.starts_with(".size")
                || (t.starts_with('#') && t != ASM_MARKER)
        }
        Line::Insn { prefix, mnem, ops } => match semantics(prefix.as_deref(), mnem, ops) {
            None => false,
            Some(s) if matches!(s.flow, Flow::Jmp | Flow::Jcc) => labels.contains_key(ops[0].as_str()),
            Some(_) => true,
        },
    })
}

fn is_mem(op: &str) -> bool {
    op.contains('(')
}

/// An immediate operand's value.
fn imm(op: &str) -> Option<i64> {
    let v = op.strip_prefix('$')?;
    match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).ok().map(|u| u as i64),
        None => v.parse().ok(),
    }
}

/// Whether `op` may be the source of an instruction whose other operand is `dst`: no
/// memory-to-memory form, and an immediate that does not fit 32 signed bits only into a
/// register by `movq` (which the assembler turns into `movabs`).
fn source_fits(op: &str, dst: &str, is_mov: bool) -> bool {
    if is_mem(op) && is_mem(dst) {
        return false;
    }
    // No instruction moves an immediate into a vector register.
    if op.starts_with('$') && is_vector_reg(dst) {
        return false;
    }
    match imm(op) {
        Some(v) if i32::try_from(v).is_err() => is_mov && !is_mem(dst),
        Some(_) => true,
        None => !op.starts_with('$'),
    }
}

const NAMES32: [&str; 16] = [
    "%eax", "%ecx", "%edx", "%ebx", "%esp", "%ebp", "%esi", "%edi", "%r8d", "%r9d", "%r10d",
    "%r11d", "%r12d", "%r13d", "%r14d", "%r15d",
];
const NAMES16: [&str; 16] = [
    "%ax", "%cx", "%dx", "%bx", "%sp", "%bp", "%si", "%di", "%r8w", "%r9w", "%r10w", "%r11w",
    "%r12w", "%r13w", "%r14w", "%r15w",
];
const NAMES8: [&str; 16] = [
    "%al", "%cl", "%dl", "%bl", "%spl", "%bpl", "%sil", "%dil", "%r8b", "%r9b", "%r10b", "%r11b",
    "%r12b", "%r13b", "%r14b", "%r15b",
];

/// The name of register `r` at `w` bits.
fn reg_name(r: usize, w: u32) -> &'static str {
    match w {
        64 => NAMES64[r],
        32 => NAMES32[r],
        16 => NAMES16[r],
        _ => NAMES8[r],
    }
}

/// Whether operand `op` names register `r`, directly (at any width) or inside an address.
fn mentions(op: &str, r: usize) -> bool {
    let op = op.trim_start_matches('*');
    gpr(op).is_some_and(|(g, _)| g == r) || mem_regs(op).contains(&r)
}

/// `op` with register `from` renamed `to` at the same width; `None` when that cannot be said
/// (a high-byte register, or a 32-bit address).
fn rename(op: &str, from: usize, to: usize) -> Option<String> {
    if let Some((g, w)) = gpr(op) {
        if g != from {
            return Some(op.to_string());
        }
        if op.ends_with('h') && op.len() == 3 {
            return None;
        }
        return Some(reg_name(to, w).to_string());
    }
    if !mem_regs(op).contains(&from) {
        return Some(op.to_string());
    }
    let from64 = NAMES64[from];
    let inner_ok = op.contains(&format!("{from64})")) || op.contains(&format!("{from64},"));
    inner_ok.then(|| op.replace(from64, NAMES64[to]))
}

/// The condition code a `set<cc>` writes, and its negation.
fn negate_cc(cc: &str) -> Option<&'static str> {
    Some(match cc {
        "e" => "ne",
        "ne" => "e",
        "z" => "nz",
        "nz" => "z",
        "l" => "ge",
        "ge" => "l",
        "g" => "le",
        "le" => "g",
        "b" => "ae",
        "ae" => "b",
        "a" => "be",
        "be" => "a",
        "c" => "nc",
        "nc" => "c",
        "s" => "ns",
        "ns" => "s",
        "o" => "no",
        "no" => "o",
        _ => return None,
    })
}

/// A value computed in the accumulator only to be copied into a register is computed in that
/// register: `movq X, %rax; OP.. %rax; movq %rax, R` becomes `movq X, R; OP.. R` when `%rax` is
/// dead after the copy, nothing in between reads or writes `R` or uses `%rax` implicitly, and
/// the window is straight-line code. Returns the edits (line -> replacement, `None` deletes).
fn retarget_edits(parsed: &[Line], a: &Analysis) -> HashMap<usize, Option<String>> {
    let mut edit: HashMap<usize, Option<String>> = HashMap::new();
    let insn = |k: usize| match &parsed[a.insns[k].line] {
        Line::Insn { prefix: None, mnem, ops } => Some((mnem.as_str(), ops.as_slice())),
        _ => None,
    };
    let mut floor = 0; // windows never overlap
    for j in 0..a.insns.len() {
        let Some(("movq", [src, dst])) = insn(j) else { continue };
        if src != "%rax" || a.live_out[j].get(RAX) {
            continue;
        }
        let Some((r, 64)) = gpr(dst) else { continue };
        if matches!(r, RAX | RSP | RBP) {
            continue;
        }
        // Walk back to the instruction that starts the value: a write of %rax that does not
        // read it.
        let mut k = j;
        let start = loop {
            if k == floor || a.insns[k - 1].line + 1 != a.insns[k].line {
                break None;
            }
            k -= 1;
            let Some((m, ops)) = insn(k) else { break None };
            let Line::Insn { prefix, mnem, ops: o } = &parsed[a.insns[k].line] else { break None };
            let Some(sm) = semantics(prefix.as_deref(), mnem, o) else { break None };
            if sm.flow != Flow::Normal
                || sm.imp_use.contains(&RAX)
                || sm.imp_def.contains(&RAX)
                || sm.imp_use.contains(&r)
                || sm.imp_def.contains(&r)
                || m.starts_with("in")
                || m.starts_with("out")
            {
                break None;
            }
            let zeroing = matches!(m, "xorl" | "xorq") && ops.len() == 2 && ops[0] == ops[1];
            let defines_rax = ops.len() == 2
                && matches!(gpr(&ops[1]), Some((RAX, 64 | 32)))
                && matches!(
                    m,
                    "movq" | "movl" | "movabsq" | "movzbq" | "movzwq" | "movsbq" | "movswq"
                        | "movslq" | "movzbl" | "movzwl" | "leaq"
                )
                && !mentions(&ops[0], RAX);
            if defines_rax || (zeroing && gpr(&ops[1]).is_some_and(|(g, _)| g == RAX)) {
                break Some(k);
            }
            if ops.iter().any(|op| mentions(op, r)) {
                break None; // reads or writes R
            }
        };
        let Some(i) = start else { continue };
        let mut window: Vec<(usize, Option<String>)> = Vec::new();
        let mut ok = true;
        for k in i..j {
            let Line::Insn { prefix, mnem, ops } = &parsed[a.insns[k].line] else { unreachable!() };
            let mut new_ops = Vec::new();
            for (n, op) in ops.iter().enumerate() {
                // The start may read R (it is read before it is written).
                if k == i && n == 0 && op.contains('(') && !mentions(op, RAX) {
                    new_ops.push(op.clone());
                    continue;
                }
                match rename(op, RAX, r) {
                    Some(x) => new_ops.push(x),
                    None => ok = false,
                }
            }
            if k == i && mnem == "movq" && new_ops[0] == new_ops[1] {
                window.push((a.insns[k].line, None));
            } else {
                window.push((a.insns[k].line, Some(render(prefix, mnem, &new_ops))));
            }
        }
        if !ok {
            continue;
        }
        for (l, e) in window {
            edit.insert(l, e);
        }
        edit.insert(a.insns[j].line, None);
        floor = j + 1;
    }
    edit
}

/// Whether instruction `k` may have `%rax` renamed `r`: straight-line, no implicit use of either,
/// and `r` not named; returns its text with the rename.
fn renamed_insn(parsed: &[Line], a: &Analysis, k: usize, r: usize) -> Option<String> {
    let Line::Insn { prefix, mnem, ops } = &parsed[a.insns[k].line] else { return None };
    let sm = semantics(prefix.as_deref(), mnem, ops)?;
    if prefix.is_some()
        || sm.flow != Flow::Normal
        || sm.imp_use.contains(&RAX)
        || sm.imp_def.contains(&RAX)
        || sm.imp_use.contains(&r)
        || sm.imp_def.contains(&r)
        || mnem.starts_with("in")
        || mnem.starts_with("out")
        || ops.iter().any(|op| mentions(op, r))
    {
        return None;
    }
    let new_ops: Option<Vec<String>> = ops.iter().map(|op| rename(op, RAX, r)).collect();
    Some(render(prefix, mnem, &new_ops?))
}

/// A value copied into the accumulator from a register that dies there is worked on in that
/// register: `movq R, %rax; OP.. %rax` becomes `OP.. R` up to where `%rax` dies, when nothing
/// in between names `R` or uses `%rax` implicitly.
fn retarget_from_source_edits(parsed: &[Line], a: &Analysis) -> HashMap<usize, Option<String>> {
    let mut edit: HashMap<usize, Option<String>> = HashMap::new();
    let mut i = 0;
    while i < a.insns.len() {
        let Line::Insn { prefix: None, mnem, ops } = &parsed[a.insns[i].line] else {
            i += 1;
            continue;
        };
        let src = match (mnem.as_str(), ops.as_slice()) {
            ("movq", [s, d]) if d == "%rax" => gpr(s),
            _ => None,
        };
        let Some((r, 64)) = src else {
            i += 1;
            continue;
        };
        if matches!(r, RAX | RSP | RBP) || a.live_out[i].get(r) || !a.live_out[i].get(RAX) {
            i += 1;
            continue;
        }
        let mut window = Vec::new();
        let mut k = i;
        let end = loop {
            if k + 1 >= a.insns.len() || a.insns[k + 1].line != a.insns[k].line + 1 {
                break None;
            }
            k += 1;
            match renamed_insn(parsed, a, k, r) {
                Some(t) => window.push((a.insns[k].line, t)),
                None => break None,
            }
            if !a.live_out[k].get(RAX) {
                break Some(k);
            }
        };
        let Some(e) = end else {
            i += 1;
            continue;
        };
        edit.insert(a.insns[i].line, None);
        for (l, t) in window {
            edit.insert(l, Some(t));
        }
        i = e + 1;
    }
    edit
}

/// Whether `m ops` always writes its last operand as a 32-bit register, which zero-extends it:
/// a shift or rotate only with a nonzero immediate count (by zero it writes nothing).
fn writes_32_zero_extending(m: &str, ops: &[String]) -> bool {
    let Some(base) = m.strip_suffix('l') else { return false };
    if !matches!(gpr(ops.last().map(String::as_str).unwrap_or("")), Some((_, 32))) {
        return false;
    }
    match base {
        "mov" | "movzb" | "movzw" | "add" | "sub" | "and" | "or" | "xor" | "imul" | "neg"
        | "not" | "inc" | "dec" | "bswap" | "lea" => true,
        "shl" | "shr" | "sar" | "rol" | "ror" => {
            ops.len() == 2 && imm(&ops[0]).is_some_and(|c| c & 31 != 0)
        }
        _ => false,
    }
}

/// `movq A, B` at `i` followed by `j` that reads `B`: `j` reads `A` in its place (the same value)
/// when nothing after `j` reads that `B`, because it dies or `j` overwrites it. `j` must not
/// update `B` in place, which would move the write to `A`. Returns `j`'s new text.
fn forward_copy(parsed: &[Line], a: &Analysis, i: usize, j: usize) -> Option<String> {
    let Line::Insn { prefix: None, mnem, ops } = &parsed[a.insns[i].line] else { return None };
    let (Some((ra, 64)), Some((rb, 64))) = (gpr(ops.first()?), gpr(ops.get(1)?)) else { return None };
    if mnem != "movq" || ra == rb || matches!(ra, RSP) || matches!(rb, RSP | RBP) {
        return None;
    }
    let Line::Insn { prefix: None, mnem: mj, ops: oj } = &parsed[a.insns[j].line] else { return None };
    let sm = semantics(None, mj, oj)?;
    if sm.flow != Flow::Normal
        || sm.imp_use.contains(&rb)
        || sm.imp_def.contains(&rb)
        || mj.starts_with("in")
        || mj.starts_with("out")
        || !oj.iter().any(|op| mentions(op, rb))
        // A shift or rotate count in a register can only be `%cl`.
        || (base_of(mj, &["shl", "sal", "shr", "sar", "rol", "ror"]).is_some()
            && oj.len() == 2
            && gpr(&oj[0]).is_some())
    {
        return None;
    }
    let mut overwrites = false;
    let mut new_ops = Vec::with_capacity(oj.len());
    for (op, role) in oj.iter().zip(&sm.roles) {
        let is_b = gpr(op).is_some_and(|(r, _)| r == rb);
        match role {
            Role::Def if is_b => {
                // A 32-bit write zero-extends, so it too replaces all of `B`.
                overwrites = gpr(op).is_some_and(|(_, w)| w >= 32);
                new_ops.push(op.clone());
            }
            Role::UseDef if is_b => return None,
            _ => new_ops.push(rename(op, rb, ra)?),
        }
    }
    if !overwrites && a.live_out[j].get(rb) {
        return None;
    }
    let Line::Insn { prefix, .. } = &parsed[a.insns[j].line] else { return None };
    Some(render(prefix, mj, &new_ops))
}

/// The 32-bit form of an operand: a register's 32-bit name, a memory operand as it is (its low
/// four bytes come first) or an immediate (`OPl` uses its low 32 bits, which is all a 32-bit
/// result keeps).
fn narrow_operand(op: &str) -> Option<String> {
    if let Some((r, w)) = gpr(op) {
        return (w == 64).then(|| reg_name(r, 32).to_string());
    }
    if is_mem(op) {
        return Some(op.to_string());
    }
    imm(op).filter(|v| i32::try_from(*v).is_ok()).map(|_| op.to_string())
}

/// Whether no instruction reads the flags as they stand after instruction `k`: up to the next
/// instruction that sets them without reading them, past flag-preserving moves only, and with no
/// label or jump in between.
fn flags_unread_after(parsed: &[Line], a: &Analysis, k: usize) -> bool {
    let mut j = k;
    loop {
        if j + 1 >= a.insns.len() || a.insns[j + 1].line != a.insns[j].line + 1 {
            return false;
        }
        j += 1;
        let Line::Insn { prefix: None, mnem, ops } = &parsed[a.insns[j].line] else { return false };
        let m = mnem.as_str();
        if keeps_flags(m) {
            continue;
        }
        let sets = base_of(m, &["add", "sub", "and", "or", "xor", "cmp", "test", "neg", "imul"]).is_some()
            || (base_of(m, &["shl", "sal", "shr", "sar"]).is_some() && ops.len() == 2 && imm(&ops[0]).is_some_and(|c| c & 63 != 0));
        return sets;
    }
}

/// The offset of a plain frame slot operand `N(%rbp)`.
fn frame_slot(op: &str) -> Option<i64> {
    let disp = op.strip_suffix("(%rbp)")?;
    if disp.is_empty() {
        return Some(0);
    }
    match disp.strip_prefix('-') {
        Some(d) => parse_int(d).map(|v| -v),
        None => parse_int(disp),
    }
}

fn parse_int(d: &str) -> Option<i64> {
    match d.strip_prefix("0x") {
        Some(h) => i64::from_str_radix(h, 16).ok(),
        None => d.parse().ok(),
    }
}

/// Within straight-line code, a frame slot read while a register still holds what was last
/// stored to it or loaded from it is read from that register: a reload becomes a register move
/// (or nothing) and a memory operand becomes the register. What a register holds is forgotten
/// when the register is written, when an overlapping slot is stored to, and at any store whose
/// address is not a plain slot, any call or exit, and any label.
fn slot_forward_edits(parsed: &[Line]) -> HashMap<usize, Option<String>> {
    let mut edit = HashMap::new();
    let mut held: Vec<(i64, usize)> = Vec::new();
    for (li, line) in parsed.iter().enumerate() {
        let Line::Insn { prefix, mnem, ops } = line else {
            if matches!(line, Line::Label(_)) {
                held.clear();
            }
            continue;
        };
        let Some(sm) = semantics(prefix.as_deref(), mnem, ops) else {
            held.clear();
            continue;
        };
        let m = mnem.as_str();
        let width = match m {
            "movq" | "addq" | "subq" | "andq" | "orq" | "xorq" | "cmpq" | "imulq" | "adcq" | "sbbq"
            | "testq" => Some(64),
            "movl" | "addl" | "subl" | "andl" | "orl" | "xorl" | "cmpl" | "imull" | "testl" => Some(32),
            _ => None,
        };
        // Rewrite a read slot to the register holding it.
        let mut new_ops = ops.clone();
        let mut rewritten = false;
        if prefix.is_none()
            && let Some(w) = width
            && ops.len() == 2
        {
            for (k, role) in sm.roles.iter().enumerate() {
                if *role != Role::Use {
                    continue;
                }
                if let Some(off) = frame_slot(&ops[k])
                    && let Some(&(_, r)) = held.iter().find(|(o, _)| *o == off)
                {
                    new_ops[k] = reg_name(r, w).to_string();
                    rewritten = true;
                }
            }
        }
        if rewritten {
            if m == "movq" && new_ops[0] == new_ops[1] {
                edit.insert(li, None);
            } else {
                edit.insert(li, Some(render(prefix, mnem, &new_ops)));
            }
        }
        // What the instruction changes.
        if prefix.is_some() || matches!(sm.flow, Flow::Call | Flow::Exit | Flow::Jmp) {
            held.clear();
            continue;
        }
        for (op, role) in ops.iter().zip(&sm.roles) {
            if !matches!(role, Role::Def | Role::UseDef) {
                continue;
            }
            if let Some((r, _)) = gpr(op) {
                held.retain(|&(_, h)| h != r);
            } else if let Some(off) = frame_slot(op) {
                held.retain(|&(o, _)| (o - off).abs() >= 8);
            } else if is_mem(op) {
                held.clear();
            }
        }
        held.retain(|(_, h)| !sm.imp_def.contains(h));
        // A whole-word store or load leaves the slot's value in the register.
        if m == "movq" && ops.len() == 2 {
            match (gpr(&ops[0]), frame_slot(&ops[1]), frame_slot(&ops[0]), gpr(&ops[1])) {
                (Some((r, 64)), Some(off), _, _) if !matches!(r, RSP | RBP) => held.push((off, r)),
                (_, _, Some(off), Some((r, 64))) if !rewritten && !matches!(r, RSP | RBP) => {
                    held.push((off, r))
                }
                _ => {}
            }
        }
    }
    edit
}

/// Whole-word stores to a frame slot that a later whole-word store overwrites before anything
/// can read it, within straight-line code. Only when the frame is reached through plain
/// `N(%rbp)` operands alone: an address of the frame taken anywhere (`leaq`, an indexed form,
/// a copy of %rbp) turns it off for the whole text.
fn dead_slot_store_edits(parsed: &[Line]) -> HashMap<usize, Option<String>> {
    let mut edit = HashMap::new();
    let frame_escapes = parsed.iter().any(|line| match line {
        Line::Insn { mnem, ops, .. } => {
            let frame_link = matches!(
                (mnem.as_str(), ops.iter().map(String::as_str).collect::<Vec<_>>().as_slice()),
                ("pushq", ["%rbp"]) | ("popq", ["%rbp"]) | ("movq", ["%rsp", "%rbp"]) | ("movq", ["%rbp", "%rsp"])
            );
            !frame_link && ops.iter().any(|op| op.contains("%rbp") && frame_slot(op).is_none())
        }
        _ => false,
    });
    if frame_escapes {
        return edit;
    }
    // Stores not yet read: (offset, line).
    let mut pending: Vec<(i64, usize)> = Vec::new();
    for (li, line) in parsed.iter().enumerate() {
        let Line::Insn { prefix, mnem, ops } = line else {
            if matches!(line, Line::Label(_)) {
                pending.clear();
            }
            continue;
        };
        let Some(sm) = semantics(prefix.as_deref(), mnem, ops) else {
            pending.clear();
            continue;
        };
        if prefix.is_some() || !matches!(sm.flow, Flow::Normal) {
            pending.clear();
            continue;
        }
        let store = match (mnem.as_str(), ops.as_slice()) {
            ("movq", [src, dst]) if !is_mem(src) => frame_slot(dst).filter(|&o| o < 0),
            _ => None,
        };
        for (k, op) in ops.iter().enumerate() {
            if store.is_some() && k == 1 {
                continue;
            }
            if let Some(off) = frame_slot(op) {
                // Read, partly written or updated: the earlier store is needed.
                pending.retain(|&(o, _)| (o - off).abs() >= 8);
            } else if is_mem(op) {
                pending.clear();
            }
        }
        if let Some(off) = store {
            if let Some(pos) = pending.iter().position(|&(o, _)| o == off) {
                edit.insert(pending[pos].1, None);
                pending.remove(pos);
            }
            pending.retain(|&(o, _)| (o - off).abs() >= 8);
            pending.push((off, li));
        }
    }
    edit
}

/// The register an instruction with no other effect writes: a move or extension into a
/// register (an extension only from a register), or a `set<cc>` of a byte register. Dropping it
/// when that register is dead is safe.
fn pure_def(m: &str, ops: &[String]) -> Option<usize> {
    let (r, w) = gpr(ops.last()?)?;
    let pure = match (m, ops.len()) {
        ("movq" | "movl", 2) => w >= 32,
        // From a register only: a load may be a device read that must happen.
        ("movzbq" | "movzwq" | "movsbq" | "movswq" | "movslq" | "movzbl" | "movzwl", 2) => {
            w >= 32 && gpr(&ops[0]).is_some()
        }
        (s, 1) if s.starts_with("set") => w == 8 && !ops[0].starts_with("%ah"),
        _ => false,
    };
    (pure && r != RSP && r != RBP).then_some(r)
}

/// Whether `m` leaves every flag as it was: a move, a load of an address or an extension.
fn keeps_flags(m: &str) -> bool {
    m.starts_with("mov") || matches!(m, "leaq" | "leal")
}

/// A carry materialised with `setc` and re-entered with `neg` before the next `adc`/`sbb`, when
/// only flag-preserving moves sit between them, is still in the carry flag: the `neg` goes (the
/// materialised copies then die and go too). Returns the line of each `neg` to delete.
fn carry_flag_handoffs(parsed: &[Line], a: &Analysis) -> Vec<usize> {
    let insn = |k: usize| match &parsed[a.insns[k].line] {
        Line::Insn { prefix: None, mnem, ops } => Some((mnem.as_str(), ops.as_slice())),
        _ => None,
    };
    let next_line = |k: usize| k + 1 < a.insns.len() && a.insns[k + 1].line == a.insns[k].line + 1;
    let mut out = Vec::new();
    for i in 0..a.insns.len() {
        // setc R8 ; movzbq R8, R64: R64 is the carry flag as 0 or 1.
        let Some(("setc", [r8])) = insn(i) else { continue };
        if !next_line(i) {
            continue;
        }
        let Some(("movzbq", [s8, d64])) = insn(i + 1) else { continue };
        let (Some((rs, 8)), Some((rd, 64))) = (gpr(r8), gpr(d64)) else { continue };
        if s8 != r8 || rs != rd {
            continue;
        }
        let mut holds = vec![rd];
        let mut k = i + 1;
        while next_line(k) && !holds.is_empty() {
            k += 1;
            let Some((m, ops)) = insn(k) else { break };
            if m == "negq"
                && let [op] = ops
                && let Some((r, 64)) = gpr(op)
                && holds.contains(&r)
                && !a.live_out[k].get(r)
            {
                // Only moves up to an `adc`/`sbb`, which reads the carry flag alone.
                let mut j = k;
                let reaches = loop {
                    if !next_line(j) {
                        break false;
                    }
                    j += 1;
                    match insn(j) {
                        Some(("adcq" | "sbbq", _)) => break true,
                        Some((mj, _)) if keeps_flags(mj) => continue,
                        _ => break false,
                    }
                };
                if reaches {
                    out.push(a.insns[k].line);
                }
                break;
            }
            if !keeps_flags(m) {
                break;
            }
            let Line::Insn { prefix, mnem, ops: o } = &parsed[a.insns[k].line] else { break };
            let Some(sm) = semantics(prefix.as_deref(), mnem, o) else { break };
            let copy = (m == "movq")
                .then(|| (gpr(&ops[0]), gpr(&ops[1])))
                .and_then(|(s, d)| Some((s?, d?)))
                .filter(|((s, sw), (_, dw))| *sw == 64 && *dw == 64 && holds.contains(s));
            for (op, role) in o.iter().zip(&sm.roles) {
                if matches!(role, Role::Def | Role::UseDef)
                    && let Some((r, _)) = gpr(op)
                {
                    holds.retain(|&h| h != r);
                }
            }
            holds.retain(|h| !sm.imp_def.contains(h));
            if let Some((_, (d, _))) = copy {
                holds.push(d);
            }
        }
    }
    out
}

/// Removes the accumulator shuffles the expression-at-a-time lowering leaves behind, using
/// register liveness to prove each rewrite: a copy through `%rax` becomes one move, an operand
/// staged in `%rcx` is used in place, a zero-extension after a 32-bit load and a move whose
/// destination register is dead disappear. A function the analysis cannot fully see is left as
/// it is.
pub(crate) fn peephole(text: &str) -> String {
    peephole_with(text, true)
}

/// [`peephole`], told whether the frame slots are the function's own (`private_slots`): only
/// then may a slot's value be taken from the register it was last stored from or loaded into,
/// because nothing else (a debugger, a spawned thread) reads or writes them meanwhile.
pub(crate) fn peephole_with(text: &str, private_slots: bool) -> String {
    let mut cur = text.to_string();
    for _ in 0..32 {
        let lines: Vec<&str> = cur.lines().collect();
        let parsed: Vec<Line> = lines.iter().map(|l| parse_line(l)).collect();
        let labels: HashMap<&str, usize> = parsed
            .iter()
            .enumerate()
            .filter_map(|(i, l)| match l {
                Line::Label(n) => Some((n.as_str(), i)),
                _ => None,
            })
            .collect();
        if text.contains("%vt") || !fully_modelled(&lines, &parsed, &labels) {
            return text.to_string();
        }
        let ret_rdx = lines.iter().any(|l| l.trim() == RET_RDX_MARKER);
        let a = analyse(&parsed, &labels, NPHYS, &|_| None, true, ret_rdx);
        let dead_after = |i: usize, r: usize| !a.live_out[i].get(r);
        let insn = |i: usize| match &parsed[a.insns[i].line] {
            Line::Insn { prefix: None, mnem, ops } => Some((mnem.as_str(), ops.as_slice())),
            _ => None,
        };
        // Replacement text per line; `None` deletes the line.
        let mut edit = retarget_edits(&parsed, &a);
        if edit.is_empty() {
            edit = retarget_from_source_edits(&parsed, &a);
        }
        for l in carry_flag_handoffs(&parsed, &a) {
            edit.insert(l, None);
        }
        if edit.is_empty() && private_slots {
            edit = slot_forward_edits(&parsed);
        }
        if edit.is_empty() && private_slots {
            edit = dead_slot_store_edits(&parsed);
        }
        if !edit.is_empty() {
            cur = apply_edits(&lines, &edit);
            continue;
        }
        let mut i = 0;
        while i < a.insns.len() {
            let li = a.insns[i].line;
            // The next instruction, only when it is the very next line: a label between the two
            // would let a jump reach the second without the first.
            let next = (i + 1 < a.insns.len() && a.insns[i + 1].line == li + 1).then_some(i + 1);
            let (Some((m, ops)), Some(j)) = (insn(i), next) else {
                // A move into a register nobody reads is dropped.
                if let Some((m, ops)) = insn(i)
                    && let Some(r) = pure_def(m, ops)
                    && dead_after(i, r)
                {
                    edit.insert(li, None);
                }
                i += 1;
                continue;
            };
            let lj = a.insns[j].line;
            let (mj, opsj) = insn(j).unwrap_or(("", &[]));
            // A move of a register to itself.
            if m == "movq" && ops.len() == 2 && ops[0] == ops[1] && gpr(&ops[0]).is_some() {
                edit.insert(li, None);
                i += 1;
                continue;
            }
            // movq X, A ; OPc R, A ; movq A, Y   ->   OPc X, R ; movq R, Y (commutative OPc, A and
            // R dead after; Y names neither)
            if let Some(k) = (j + 1 < a.insns.len() && a.insns[j + 1].line == lj + 1).then_some(j + 1)
                && m == "movq"
                && ops.len() == 2
                && let Some((ra, 64)) = gpr(&ops[1])
                && matches!(mj, "addq" | "andq" | "orq" | "xorq" | "imulq")
                && opsj.len() == 2
                && opsj[1] == ops[1]
                && let Some((rr, 64)) = gpr(&opsj[0])
                && rr != ra
                && !matches!(rr, RSP | RBP)
                && !imm(&ops[0]).is_some_and(|v| i32::try_from(v).is_err())
                && let Some(("movq", [src_k, dst_k])) = insn(k)
                && src_k == &ops[1]
                && !mentions(dst_k, ra)
                && (dst_k == &opsj[0] || !mentions(dst_k, rr))
                && (dst_k == &opsj[0] || dead_after(j, rr))
                && dead_after(k, ra)
            {
                let lk = a.insns[k].line;
                edit.insert(li, Some(format!("    {mj} {}, {}", ops[0], opsj[0])));
                if dst_k == &opsj[0] {
                    // The result lands back in R: no copy at all.
                    edit.insert(lj, None);
                } else {
                    edit.insert(lj, Some(format!("    movq {}, {dst_k}", opsj[0])));
                }
                edit.insert(lk, None);
                i += 3;
                continue;
            }
            // OPc B, A ; movq A, B   ->   OPc A, B (commutative, A dies at the copy)
            if matches!(m, "addq" | "andq" | "orq" | "xorq" | "imulq")
                && ops.len() == 2
                && let (Some((rb, 64)), Some((ra, 64))) = (gpr(&ops[0]), gpr(&ops[1]))
                && rb != ra
                && mj == "movq"
                && opsj.len() == 2
                && opsj[0] == ops[1]
                && opsj[1] == ops[0]
                && dead_after(j, ra)
            {
                edit.insert(li, Some(format!("    {m} {}, {}", ops[1], ops[0])));
                edit.insert(lj, None);
                i += 2;
                continue;
            }
            // OPq X, R ; movl R32, R32   ->   OPl X32, R32 (the low half of the result is the
            // same; a 32-bit write zero-extends), when nothing reads the 64-bit operation's flags
            if matches!(m, "addq" | "subq" | "andq" | "orq" | "xorq" | "imulq")
                && ops.len() == 2
                && let Some((r, 64)) = gpr(&ops[1])
                && mj == "movl"
                && opsj.len() == 2
                && opsj[0] == opsj[1]
                && gpr(&opsj[0]) == Some((r, 32))
                && let Some(x32) = narrow_operand(&ops[0])
                && flags_unread_after(&parsed, &a, j)
            {
                edit.insert(li, Some(format!("    {}l {x32}, {}", &m[..m.len() - 1], opsj[0])));
                edit.insert(lj, None);
                i += 2;
                continue;
            }
            // movq A, B ; OP ..B..   ->   OP ..A.. when OP is the last reader of that B
            if let Some(t) = forward_copy(&parsed, &a, i, j) {
                edit.insert(li, None);
                edit.insert(lj, Some(t));
                i += 2;
                continue;
            }
            // movq R, M ; OP M, X   ->   movq R, M ; OP R, X (M only read): no store-to-load
            // forwarding on the dependency chain
            if m == "movq"
                && ops.len() == 2
                && let Some((r, 64)) = gpr(&ops[0])
                && is_mem(&ops[1])
                && !mentions(&ops[1], r)
                && opsj.len() == 2
                && opsj[0] == ops[1]
                && let Some(w) = match mj {
                    "addq" | "subq" | "andq" | "orq" | "xorq" | "cmpq" | "imulq" | "adcq" | "sbbq" => Some(64),
                    "addl" | "subl" | "andl" | "orl" | "xorl" | "cmpl" | "imull" => Some(32),
                    _ => None,
                }
                && (gpr(&opsj[1]).is_some() || mj.starts_with("cmp"))
            {
                edit.insert(lj, Some(format!("    {mj} {}, {}", reg_name(r, w), opsj[1])));
                i += 2;
                continue;
            }
            // movq R, M ; movq M, R2   ->   movq R, M ; movq R, R2 (nothing when R2 is R)
            if m == "movq"
                && mj == "movq"
                && ops.len() == 2
                && opsj.len() == 2
                && matches!(gpr(&ops[0]), Some((_, 64)))
                && is_mem(&ops[1])
                && opsj[0] == ops[1]
                && matches!(gpr(&opsj[1]), Some((_, 64)))
            {
                if opsj[1] == ops[0] {
                    edit.insert(lj, None);
                } else {
                    edit.insert(lj, Some(render(&None, "movq", &[ops[0].clone(), opsj[1].clone()])));
                }
                i += 2;
                continue;
            }
            // movq X, %rax ; cmpq Y, %rax   ->   cmpq Y, X   (X a register or memory)
            if m == "movq"
                && mj == "cmpq"
                && ops.len() == 2
                && opsj.len() == 2
                && ops[1] == "%rax"
                && opsj[1] == "%rax"
                && !ops[0].starts_with('$')
                && !mentions(&ops[0], RAX)
                && !mentions(&opsj[0], RAX)
                && dead_after(j, RAX)
                && source_fits(&opsj[0], &ops[0], false)
            {
                edit.insert(li, None);
                edit.insert(lj, Some(render(&None, "cmpq", &[opsj[0].clone(), ops[0].clone()])));
                i += 2;
                continue;
            }
            // set<cc> %al ; movzbq %al, %rax ; cmpq $0, %rax ; je/jne L   ->   j<cc'> L
            // when the 0/1 value is not read on either path.
            if let Some(cc) = m.strip_prefix("set")
                && ops.len() == 1
                && ops[0] == "%al"
                && i + 3 < a.insns.len()
                && (1..=3).all(|d| a.insns[i + d].line == li + d)
                && insn(i + 1) == Some(("movzbq", &["%al".to_string(), "%rax".to_string()][..]))
                && insn(i + 2) == Some(("cmpq", &["$0".to_string(), "%rax".to_string()][..]))
                && let Some((jm, [target])) = insn(i + 3)
                && matches!(jm, "je" | "jne")
                && dead_after(i + 3, RAX)
                && let Some(neg) = negate_cc(cc)
            {
                let jcc = if jm == "jne" { cc } else { neg };
                edit.insert(li, None);
                edit.insert(li + 1, None);
                edit.insert(li + 2, None);
                edit.insert(li + 3, Some(format!("    j{jcc} {target}")));
                i += 4;
                continue;
            }
            // movq A, %rax ; movq %rax, B   ->   movq A, B
            if m == "movq"
                && mj == "movq"
                && ops.len() == 2
                && opsj.len() == 2
                && ops[1] == "%rax"
                && opsj[0] == "%rax"
                && ops[0] != "%rax"
                && opsj[1] != "%rax"
                && !opsj[1].contains("%rax")
                && dead_after(j, RAX)
                && source_fits(&ops[0], &opsj[1], true)
            {
                edit.insert(li, Some(render(&None, "movq", &[ops[0].clone(), opsj[1].clone()])));
                edit.insert(lj, None);
                i += 2;
                continue;
            }
            // movq A, %rcx ; OPq %rcx, %rax   ->   OPq A, %rax
            if m == "movq"
                && ops.len() == 2
                && ops[1] == "%rcx"
                && !ops[0].contains("%rcx")
                && matches!(mj, "addq" | "subq" | "andq" | "orq" | "xorq" | "imulq" | "cmpq" | "testq" | "adcq" | "sbbq")
                && opsj.len() == 2
                && opsj[0] == "%rcx"
                && opsj[1] == "%rax"
                && dead_after(j, RCX)
                && source_fits(&ops[0], "%rax", false)
            {
                edit.insert(li, None);
                edit.insert(lj, Some(render(&None, mj, &[ops[0].clone(), "%rax".to_string()])));
                i += 2;
                continue;
            }
            // OPl .., R32 ; movl R32, R32   ->   OPl .., R32 (a 32-bit write zero-extends)
            if mj == "movl"
                && opsj.len() == 2
                && opsj[0] == opsj[1]
                && matches!(gpr(&opsj[0]), Some((_, 32)))
                && ops.last() == Some(&opsj[0])
                && writes_32_zero_extending(m, ops)
            {
                edit.insert(lj, None);
                i += 2;
                continue;
            }
            // movl X, %eax ; movl %eax, %eax   ->   movl X, %eax (a 32-bit write zero-extends)
            if m == "movl"
                && ops.len() == 2
                && ops[1] == "%eax"
                && mj == "movl"
                && opsj.len() == 2
                && opsj[0] == "%eax"
                && opsj[1] == "%eax"
            {
                edit.insert(lj, None);
                i += 2;
                continue;
            }
            // movq %rax, R ; movq R, %rax   ->   movq %rax, R
            if m == "movq"
                && mj == "movq"
                && ops.len() == 2
                && opsj.len() == 2
                && ops[0] == "%rax"
                && gpr(&ops[1]).is_some()
                && opsj[0] == ops[1]
                && opsj[1] == "%rax"
            {
                edit.insert(lj, None);
                i += 2;
                continue;
            }
            if let Some(r) = pure_def(m, ops)
                && dead_after(i, r)
            {
                edit.insert(li, None);
            }
            i += 1;
        }
        if edit.is_empty() {
            break;
        }
        cur = apply_edits(&lines, &edit);
    }
    cur
}

/// The text with each edited line replaced (`Some`) or deleted (`None`).
fn apply_edits(lines: &[&str], edit: &HashMap<usize, Option<String>>) -> String {
    let mut out = String::new();
    for (k, l) in lines.iter().enumerate() {
        match edit.get(&k) {
            Some(None) => continue,
            Some(Some(t)) => out.push_str(t),
            None => out.push_str(l),
        }
        out.push('\n');
    }
    out
}

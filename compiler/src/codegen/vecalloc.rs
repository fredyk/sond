// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Register allocation for vector values, over a function's text after the general-register
//! allocator has run.
//!
//! The vector codegen (`vector.rs`) names every vector value with a virtual register: `%vxN`
//! when it is read or written as 128 bits, `%vyN` as 256 (the same `N` is the same value; the
//! low half of a 256-bit value is read as `%vxN`). This pass gives each one a physical register
//! `%xmmK` / `%ymmK`:
//!
//! 1. Liveness over the control-flow graph, with the physical vector registers as precoloured
//!    nodes: a `call` writes all sixteen (System V keeps none of them across a call) and reads
//!    the eight argument registers, `ret` reads `%xmm0`/`%ymm0`, and the scalar `f64` code reads
//!    and writes the physical `%xmm0`/`%xmm1` it names.
//! 2. An interference graph (a definition interferes with what is live after it, a full-width
//!    copy excepted) and Chaitin-Briggs colouring: simplify by degree, spill candidates by use
//!    count weighted 10x per loop level over degree, optimistic select, and a copy preference so
//!    a parameter stays where it arrived and a result is computed where it is returned.
//! 3. If every value got one of the 16 registers, done. Otherwise colour again with 14, and every
//!    value left over lives in a frame slot of its own (16 bytes, 32 for a 256-bit value) below
//!    the frame: it is loaded into `%xmm14`/`%xmm15` before an instruction that reads it and stored
//!    from there after one that writes it. A value live across a call always ends up there.
//!
//! The frame is not always 16-byte aligned (a call inside another call's argument list, an
//! interrupt handler), so spills use the unaligned moves (`movdqu`) and legacy SSE never reads a
//! slot as a memory operand; VEX forms, which take any address, do.

use super::regalloc::{Flow, Line, Role, parse_line, render, semantics};
use std::collections::HashMap;

const NPHYS: usize = 16;

/// The vector register an operand names: `(bit index, is 256-bit)`. Physical registers are
/// indexes 0..16, the virtual register `N` is `16 + N`.
fn vector_operand(op: &str) -> Option<(usize, bool)> {
    let num = |s: &str| s.parse::<usize>().ok();
    if let Some(r) = op.strip_prefix("%xmm") {
        return num(r).filter(|&k| k < NPHYS).map(|k| (k, false));
    }
    if let Some(r) = op.strip_prefix("%ymm") {
        return num(r).filter(|&k| k < NPHYS).map(|k| (k, true));
    }
    if let Some(r) = op.strip_prefix("%vx") {
        return num(r).map(|k| (NPHYS + k, false));
    }
    if let Some(r) = op.strip_prefix("%vy") {
        return num(r).map(|k| (NPHYS + k, true));
    }
    None
}

struct Insn {
    line: usize,
    uses: Vec<usize>,
    defs: Vec<usize>,
    flow: Flow,
    target: Option<usize>,
    /// A full-width register copy `(from, to)`.
    copy: Option<(usize, usize)>,
}

#[derive(Clone, PartialEq, Eq)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Self {
        Bits(vec![0; n.div_ceil(64)])
    }
    fn set(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }
    fn clear(&mut self, i: usize) {
        self.0[i / 64] &= !(1 << (i % 64));
    }
    fn or(&mut self, o: &Bits) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a |= *b;
        }
    }
    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &bits)| {
            (0..64).filter(move |b| bits >> b & 1 == 1).map(move |b| w * 64 + b)
        })
    }
}

/// Allocates the vector registers of one function's text. `vex` says the function is compiled
/// for AVX (its spill code is VEX-encoded too). Text without virtual vector registers is
/// returned as it is.
pub(crate) fn allocate(text: &str, vex: bool) -> String {
    if !text.contains("%vx") && !text.contains("%vy") {
        return text.to_string();
    }
    assert!(
        !text.contains(super::regalloc::ASM_MARKER),
        "inline `asm` in a function that holds vector values is not supported: the allocator \
         cannot see which vector registers the instruction uses. Move the `asm` to its own function."
    );
    let lines: Vec<&str> = text.lines().collect();
    let parsed: Vec<Line> = lines.iter().map(|l| parse_line(l)).collect();
    let mut nv = 0usize;
    let mut wide = vec![false; 0];
    for l in &parsed {
        if let Line::Insn { ops, .. } = l {
            for op in ops {
                if let Some((b, w)) = vector_operand(op)
                    && b >= NPHYS
                {
                    let v = b - NPHYS;
                    if v >= nv {
                        nv = v + 1;
                        wide.resize(nv, false);
                    }
                    wide[v] |= w;
                }
            }
        }
    }
    let nbits = NPHYS + nv;

    // Instructions with their vector uses and definitions.
    let labels: HashMap<&str, usize> = parsed
        .iter()
        .enumerate()
        .filter_map(|(i, l)| match l {
            Line::Label(n) => Some((n.as_str(), i)),
            _ => None,
        })
        .collect();
    let mut insns: Vec<Insn> = Vec::new();
    let mut line_to_insn: HashMap<usize, usize> = HashMap::new();
    for (li, l) in parsed.iter().enumerate() {
        let Line::Insn { prefix, mnem, ops } = l else { continue };
        let sem = semantics(prefix.as_deref(), mnem, ops);
        let mentions_virtual = ops.iter().any(|o| vector_operand(o).is_some_and(|(b, _)| b >= NPHYS));
        let Some(sem) = sem else {
            assert!(
                !mentions_virtual,
                "vecalloc: an instruction it does not model holds a vector value: `{}`",
                lines[li].trim()
            );
            continue;
        };
        let mut uses = Vec::new();
        let mut defs = Vec::new();
        for (k, op) in ops.iter().enumerate() {
            let Some((b, w)) = vector_operand(op) else { continue };
            match sem.roles.get(k).copied().unwrap_or(Role::Use) {
                Role::Use => uses.push(b),
                // A legacy-SSE write of 128 bits keeps the upper half of a 256-bit register;
                // nothing of ours lives there, so it is a plain definition. A `movq`/`movd` into
                // a vector register zeroes the rest of it.
                Role::Def => defs.push(b),
                Role::UseDef => {
                    uses.push(b);
                    defs.push(b);
                }
                Role::Addr => {}
            }
            let _ = w;
        }
        if sem.flow == Flow::Call {
            uses.extend(0..8);
            defs.extend(0..NPHYS);
        }
        if mnem == "ret" {
            uses.push(0);
        }
        let copy = match (mnem.as_str(), ops.as_slice()) {
            ("movdqa" | "vmovdqa" | "movaps" | "vmovaps", [a, b]) => match (vector_operand(a), vector_operand(b)) {
                (Some((x, wx)), Some((y, wy))) if wx == wy => Some((x, y)),
                _ => None,
            },
            _ => None,
        };
        line_to_insn.insert(li, insns.len());
        insns.push(Insn { line: li, uses, defs, flow: sem.flow, target: None, copy });
    }
    let n = insns.len();
    let label_insn = |li: usize| -> usize {
        (li..parsed.len()).find_map(|j| line_to_insn.get(&j).copied()).unwrap_or(n)
    };
    for ins in insns.iter_mut() {
        if matches!(ins.flow, Flow::Jmp | Flow::Jcc)
            && let Line::Insn { ops, .. } = &parsed[ins.line]
        {
            ins.target = labels.get(ops[0].as_str()).map(|&l| label_insn(l));
        }
    }
    let succs: Vec<Vec<usize>> = insns
        .iter()
        .enumerate()
        .map(|(i, ins)| {
            let v = match ins.flow {
                Flow::Normal | Flow::Call => vec![i + 1],
                Flow::Jmp => ins.target.into_iter().collect(),
                Flow::Jcc => ins.target.into_iter().chain([i + 1]).collect(),
                Flow::Exit => vec![],
            };
            v.into_iter().filter(|&s| s < n).collect()
        })
        .collect();

    // Backward liveness to a fixed point.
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
    if let Some(i0) = (0..n).next() {
        let stray: Vec<usize> = live_in[i0].iter().filter(|&b| b >= NPHYS).collect();
        assert!(stray.is_empty(), "vecalloc: vector value(s) {stray:?} read before written");
    }

    // Loop depth from back edges, for the spill weights.
    let mut depth = vec![0u32; n];
    for (j, ins) in insns.iter().enumerate() {
        if let Some(t) = ins.target
            && t <= j
        {
            for d in &mut depth[t..=j] {
                *d += 1;
            }
        }
    }
    let mut cost = vec![0f64; nbits];
    for (i, ins) in insns.iter().enumerate() {
        let w = 10f64.powi(depth[i].min(6) as i32);
        for &b in ins.uses.iter().chain(&ins.defs) {
            cost[b] += w;
        }
    }
    // A value live across at most two instructions frees no register by being spilled (its
    // reload would sit where it is used): never a spill candidate.
    let mut span = vec![0usize; nbits];
    for out in &live_out {
        for b in out.iter() {
            span[b] += 1;
        }
    }
    for b in NPHYS..nbits {
        if span[b] <= 2 {
            cost[b] = f64::INFINITY;
        }
    }

    // Interference and copy preferences.
    let mut adj: Vec<Vec<bool>> = vec![vec![false; nbits]; nbits];
    let mut prefs: Vec<Vec<usize>> = vec![Vec::new(); nbits];
    for (i, ins) in insns.iter().enumerate() {
        for &d in &ins.defs {
            for l in live_out[i].iter() {
                if l == d || ins.copy.is_some_and(|(from, _)| from == l) {
                    continue;
                }
                adj[d][l] = true;
                adj[l][d] = true;
            }
        }
        if let Some((a, b)) = ins.copy {
            prefs[a].push(b);
            prefs[b].push(a);
        }
    }


    let order_and_color = |k: usize| -> (HashMap<usize, usize>, Vec<usize>) {
        let mut removed = vec![false; nbits];
        let mut degree: Vec<usize> = (0..nbits)
            .map(|v| (0..nbits).filter(|&u| adj[v][u]).count())
            .collect();
        let mut stack = Vec::new();
        let mut remaining: Vec<usize> = (NPHYS..nbits).collect();
        while !remaining.is_empty() {
            let pick = remaining
                .iter()
                .position(|&v| degree[v] < k)
                .unwrap_or_else(|| {
                    // The cheapest to spill: least weighted use per neighbour.
                    let mut best = 0;
                    let mut best_score = f64::INFINITY;
                    for (idx, &v) in remaining.iter().enumerate() {
                        let score = cost[v] / (degree[v].max(1) as f64);
                        if score < best_score {
                            best_score = score;
                            best = idx;
                        }
                    }
                    best
                });
            let v = remaining.swap_remove(pick);
            removed[v] = true;
            for u in 0..nbits {
                if adj[v][u] && !removed[u] {
                    degree[u] = degree[u].saturating_sub(1);
                }
            }
            stack.push(v);
        }
        let mut color: HashMap<usize, usize> = (0..NPHYS).map(|p| (p, p)).collect();
        let mut spilled = Vec::new();
        while let Some(v) = stack.pop() {
            let mut taken = vec![false; NPHYS];
            for u in 0..nbits {
                if adj[v][u]
                    && let Some(&c) = color.get(&u)
                {
                    taken[c] = true;
                }
            }
            let preferred = prefs[v]
                .iter()
                .filter_map(|p| color.get(p).copied())
                .find(|&c| c < k && !taken[c]);
            match preferred.or_else(|| (0..k).find(|&c| !taken[c])) {
                Some(c) => {
                    color.insert(v, c);
                }
                None => spilled.push(v),
            }
        }
        (color, spilled)
    };

    let (mut color, mut spilled) = order_and_color(NPHYS);
    if !spilled.is_empty() {
        (color, spilled) = order_and_color(NPHYS - 2);
    }

    // Spill slots below the current frame.
    let rbp_line = lines.iter().position(|l| l.trim() == "movq %rsp, %rbp");
    let frame_line = rbp_line.and_then(|r| {
        let t = lines.get(r + 1)?.trim();
        (t.starts_with("subq $") && t.ends_with(", %rsp")).then_some(r + 1)
    });
    let frame: i32 = frame_line
        .map(|f| {
            let t = lines[f].trim();
            t["subq $".len()..t.len() - ", %rsp".len()].parse().unwrap_or(0)
        })
        .unwrap_or(0);
    let mut next = frame;
    let mut slot: HashMap<usize, i32> = HashMap::new();
    spilled.sort();
    for &v in &spilled {
        let size = if wide[v - NPHYS] { 32 } else { 16 };
        next = (next + size + 15) & !15;
        slot.insert(v, -next);
    }
    if !spilled.is_empty() {
        assert!(rbp_line.is_some(), "vecalloc: spilling in a function without a frame");
    }
    let new_frame = (next + 15) & !15;
    let mov = if vex { "vmovdqu" } else { "movdqu" };
    // A spilled value read as the source operand of an instruction is read from its slot in
    // place only under VEX, which takes any address. Legacy SSE faults on a memory operand
    // that is not 16-byte aligned, and the slot is aligned only if the frame is: a call made
    // while the caller still has values pushed (a call inside another call's argument list)
    // enters the callee 8 bytes off, as does an interrupt handler. Legacy SSE loads the slot
    // with `movdqu` first.
    let fold_ok = vex;

    let mut out = String::with_capacity(text.len() + 64);
    let emit_frame_after_rbp = |out: &mut String, i: usize| {
        if Some(i) == rbp_line && frame_line.is_none() && new_frame > 0 {
            out.push_str(&format!("    subq ${new_frame}, %rsp\n"));
        }
    };
    // A spilled value just stored from a register is still in that register for the next
    // instruction, which reads it there instead of from its slot.
    let mut held: Option<(usize, usize)> = None;
    for (i, l) in lines.iter().enumerate() {
        let carried = held.take();
        if Some(i) == frame_line && new_frame != frame {
            out.push_str(&format!("    subq ${new_frame}, %rsp\n"));
            continue;
        }
        let Line::Insn { prefix, mnem, ops } = &parsed[i] else {
            out.push_str(l);
            out.push('\n');
            emit_frame_after_rbp(&mut out, i);
            continue;
        };
        if !ops.iter().any(|o| vector_operand(o).is_some_and(|(b, _)| b >= NPHYS)) {
            out.push_str(l);
            out.push('\n');
            emit_frame_after_rbp(&mut out, i);
            continue;
        }
        let node = |op: &str| vector_operand(op);
        let reg_of = |b: usize, w: bool| -> String {
            let r = if b < NPHYS { b } else { *color.get(&b).expect("coloured or spilled") };
            if w { format!("%ymm{r}") } else { format!("%xmm{r}") }
        };
        let name = |r: usize, w: bool| if w { format!("%ymm{r}") } else { format!("%xmm{r}") };
        let in_reg = |b: usize| carried.filter(|c| c.0 == b).map(|c| c.1);
        let is_copy = matches!(mnem.as_str(), "movdqa" | "vmovdqa" | "movaps" | "vmovaps") && ops.len() == 2;
        if is_copy
            && let (Some((src, ws)), Some((dst, wd))) = (node(&ops[0]), node(&ops[1]))
        {
            let w = ws || wd;
            match (slot.get(&src).copied(), slot.get(&dst).copied()) {
                (Some(a), Some(b)) if a == b => {}
                (Some(a), Some(b)) => {
                    let r = match in_reg(src) {
                        Some(r) => r,
                        None => {
                            out.push_str(&format!("    {mov} {a}(%rbp), {}\n", name(14, w && vex)));
                            14
                        }
                    };
                    out.push_str(&format!("    {mov} {}, {b}(%rbp)\n", name(r, w && vex)));
                    held = Some((dst, r));
                }
                (Some(a), None) => {
                    match in_reg(src) {
                        Some(r) => out.push_str(&format!("    {mnem} {}, {}\n", name(r, wd), reg_of(dst, wd))),
                        None => out.push_str(&format!("    {mov} {a}(%rbp), {}\n", reg_of(dst, wd))),
                    }
                    // A copy that does not write the forwarding register keeps it.
                    held = carried.filter(|c| color.get(&dst) != Some(&c.1));
                }
                (None, Some(b)) => {
                    out.push_str(&format!("    {mov} {}, {b}(%rbp)\n", reg_of(src, ws)));
                    held = Some((dst, *color.get(&src).unwrap_or(&src)));
                }
                (None, None) => {
                    let (rs, rd) = (reg_of(src, ws), reg_of(dst, wd));
                    if rs != rd {
                        out.push_str(&render(prefix, mnem, &[rs, rd]));
                        out.push('\n');
                    }
                    held = carried.filter(|c| color.get(&dst) != Some(&c.1));
                }
            }
            continue;
        }
        let roles = semantics(prefix.as_deref(), mnem, ops).map(|s| s.roles).unwrap_or_default();
        let role = |k: usize| roles.get(k).copied().unwrap_or(Role::Use);
        // The operand read in place from its slot, if any: the first non-immediate operand,
        // when it is a read-only source and the instruction takes an address there.
        let first = ops.iter().position(|o| !o.starts_with('$'));
        let foldable_mnem = !matches!(
            mnem.trim_start_matches('v'),
            "movd" | "movq" | "movdqa" | "movdqu" | "zeroupper" | "extracti128"
        ) && !mnem.trim_start_matches('v').starts_with("pinsr")
            && !mnem.trim_start_matches('v').starts_with("pextr")
            && !mnem.trim_start_matches('v').starts_with("pbroadcast")
            // A shift by an immediate takes its source in a register only (the memory form
            // is AVX-512).
            && !(["psll", "psrl", "psra"].iter().any(|p| mnem.trim_start_matches('v').starts_with(p))
                && ops.first().is_some_and(|o| o.starts_with('$')));
        let fold = first.filter(|&k| {
            fold_ok
                && foldable_mnem
                && role(k) == Role::Use
                && ops.len() >= 2
                && k + 1 < ops.len()
                && node(&ops[k]).is_some_and(|(b, _)| {
                    slot.contains_key(&b)
                        && in_reg(b).is_none()
                        && ops.iter().enumerate().all(|(j, o)| j == k || node(o).map(|x| x.0) != Some(b) || role(j) == Role::Use)
                })
        });
        let mut scratch: HashMap<usize, usize> = HashMap::new();
        let mut loads = Vec::new();
        let mut stores = Vec::new();
        let mut next_scratch = 14;
        let mut fresh = || {
            if carried.is_some_and(|c| c.1 == next_scratch && ops.iter().any(|o| node(o).map(|x| x.0) == Some(c.0))) {
                next_scratch += 1;
            }
            let s = next_scratch;
            next_scratch += 1;
            s
        };
        let mut new_ops: Vec<String> = Vec::with_capacity(ops.len());
        for (k, op) in ops.iter().enumerate() {
            let Some((b, w)) = node(op) else {
                new_ops.push(op.clone());
                continue;
            };
            let Some(&off) = slot.get(&b) else {
                new_ops.push(reg_of(b, w));
                continue;
            };
            if Some(k) == fold {
                new_ops.push(format!("{off}(%rbp)"));
                continue;
            }
            let reads = matches!(role(k), Role::Use | Role::UseDef);
            let writes = matches!(role(k), Role::Def | Role::UseDef);
            // A value forwarded in its own coloured register (a copy's source) is read there
            // but never written there: that register still holds the source.
            let forwarded = match role(k) {
                Role::Use => in_reg(b),
                Role::UseDef => in_reg(b).filter(|&r| r >= 14),
                _ => None,
            };
            let s = *scratch.entry(b).or_insert_with(|| forwarded.unwrap_or_else(|| if reads { fresh() } else { 14 }));
            let ww = wide[b - NPHYS] && vex;
            let full = if ww { format!("%ymm{s}") } else { format!("%xmm{s}") };
            if reads && forwarded.is_none() && !loads.iter().any(|(bb, _): &(usize, String)| *bb == b) {
                // Still in the register a copy stored it from: copied from there, not reloaded.
                let from = match in_reg(b) {
                    Some(r) => name(r, ww),
                    None => format!("{off}(%rbp)"),
                };
                let ld = if in_reg(b).is_some() { if vex { "vmovdqa" } else { "movdqa" } } else { mov };
                loads.push((b, format!("    {ld} {from}, {full}")));
            }
            if writes && !stores.iter().any(|(bb, _): &(usize, String)| *bb == b) {
                stores.push((b, format!("    {mov} {full}, {off}(%rbp)")));
            }
            new_ops.push(if w { format!("%ymm{s}") } else { format!("%xmm{s}") });
        }
        drop(fresh);
        assert!(next_scratch <= 16, "vecalloc: more than two spilled operands read by `{}`", l.trim());
        for (_, ld) in &loads {
            out.push_str(ld);
            out.push('\n');
        }
        out.push_str(&render(prefix, mnem, &new_ops));
        out.push('\n');
        for (_, st) in &stores {
            out.push_str(st);
            out.push('\n');
        }
        if let [(b, _)] = stores.as_slice() {
            held = scratch.get(b).map(|&s| (*b, s));
        }
    }
    out
}

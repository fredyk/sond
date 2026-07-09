// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The register allocator (`regalloc.rs`) on hand-written function text: what it promotes,
//! what it must leave in memory, and the registers it must not take. The end-to-end behaviour
//! (programs that still compute the same thing) is in `tests.rs` and `intrinsics_tests.rs`,
//! which go through it on every compile.

use super::regalloc::{Promote, allocate, peephole, peephole_with};
use std::collections::HashSet;

fn cands(offs: &[i32]) -> HashSet<i32> {
    offs.iter().copied().collect()
}

fn body(lines: &[&str]) -> String {
    let mut s = String::from(".text\n.globl f\nf:\n    pushq %rbp\n    movq %rsp, %rbp\n");
    for l in lines {
        s.push_str(l);
        s.push('\n');
    }
    s
}

fn epilogue() -> [&'static str; 4] {
    [".Lret0:", "    movq %rbp, %rsp", "    popq %rbp", "    ret"]
}

fn with_epilogue(lines: &[&'static str]) -> Vec<&'static str> {
    let mut v = lines.to_vec();
    v.extend(epilogue());
    v
}

#[test]
fn a_temporary_is_lowered_to_a_frame_slot_when_nothing_is_promoted() {
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq $1, %rax",
        "    movq %rax, %vt0",
        "    movq $2, %rax",
        "    movq %rax, %rcx",
        "    movq %vt0, %rax",
        "    addq %rcx, %rax",
    ]));
    let out = allocate(&src, &cands(&[]), Promote::No);
    assert!(!out.contains("%vt"), "every temporary is lowered:\n{out}");
    assert!(out.contains("subq $32, %rsp"), "the frame grows by a 16-aligned slot:\n{out}");
    assert!(out.contains("movq %rax, -24(%rbp)"), "{out}");
    assert!(out.contains("movq -24(%rbp), %rax"), "{out}");
}

#[test]
fn a_temporary_without_a_frame_gets_one() {
    let src = body(&with_epilogue(&[
        "    movq $1, %rax",
        "    movq %rax, %vt0",
        "    movq %vt0, %rcx",
    ]));
    let out = allocate(&src, &cands(&[]), Promote::No);
    assert!(out.contains("    movq %rsp, %rbp\n    subq $16, %rsp\n"), "{out}");
    assert!(out.contains("movq %rax, -8(%rbp)"), "{out}");
}

#[test]
fn a_slot_used_only_as_a_word_lives_in_a_register() {
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq %rdi, -8(%rbp)",
        "    movq -8(%rbp), %rax",
        "    addq -8(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    assert!(!out.contains("-8(%rbp)"), "the slot is promoted:\n{out}");
    // No call anywhere: a caller-saved register, nothing to save. The parameter can stay in the
    // very register it arrived in, which deletes the move.
    assert!(!out.contains("pushq %rbx") && !out.contains("%rbx"), "{out}");
}

#[test]
fn an_address_taken_slot_stays_in_memory() {
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq $5, -8(%rbp)",
        "    leaq -8(%rbp), %rdi",
        "    call g",
        "    movq -8(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    assert!(out.contains("movq $5, -8(%rbp)") && out.contains("leaq -8(%rbp), %rdi"), "{out}");
}

#[test]
fn a_slot_read_narrow_stays_in_memory() {
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq %rdi, -8(%rbp)",
        "    movl -8(%rbp), %eax",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    assert!(out.contains("movq %rdi, -8(%rbp)") && out.contains("movl -8(%rbp), %eax"), "{out}");
}

#[test]
fn a_slot_overlapped_by_another_access_stays_in_memory() {
    // A byte store at -5(%rbp) lands inside the word at -8(%rbp).
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq %rdi, -8(%rbp)",
        "    movb %al, -5(%rbp)",
        "    movq -8(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    assert!(out.contains("movq -8(%rbp), %rax"), "{out}");
}

#[test]
fn a_value_live_across_a_call_takes_a_callee_saved_register_and_saves_it() {
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq %rdi, -8(%rbp)",
        "    call g",
        "    movq -8(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    assert!(out.contains("movq %rdi, %rbx"), "{out}");
    assert!(out.contains("movq %rbx, %rax"), "{out}");
    // Saved below the frame on entry, restored before the frame is torn down.
    assert!(out.contains("subq $32, %rsp"), "{out}");
    assert!(out.contains("movq %rbx, -24(%rbp)"), "{out}");
    let restore = out.find("movq -24(%rbp), %rbx").expect("restored");
    let teardown = out.find("movq %rbp, %rsp").unwrap();
    assert!(restore < teardown, "{out}");
}

#[test]
fn two_live_values_get_two_registers() {
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq %rdi, -8(%rbp)",
        "    movq %rsi, -16(%rbp)",
        "    movq -8(%rbp), %rax",
        "    addq -16(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8, -16]), Promote::Yes);
    assert!(!out.contains("(%rbp)"), "{out}");
    // Both arguments stay where they arrived.
    assert!(out.contains("movq %rdi, %rax") && out.contains("addq %rsi, %rax"), "{out}");
}

#[test]
fn a_register_the_code_writes_is_not_given_to_a_value_live_across_the_write() {
    // `syscall` clobbers %rcx and %r11, the coverage mark writes %r11, `divq` writes %rdx.
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq $7, -8(%rbp)",
        "    movq $60, %rax",
        "    syscall",
        "    movq __cov_ptr(%rip), %r11",
        "    movq -8(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    assert!(!out.contains("movq $7, %r11") && !out.contains("movq $7, %rcx"), "{out}");
    // The syscall reads rdi, rsi, rdx, r10, r8, r9: none of those may hold it either.
    for r in ["%rcx", "%r11", "%rdi", "%rsi", "%rdx", "%r10", "%r8", "%r9"] {
        assert!(!out.contains(&format!("movq $7, {r}\n")), "{r}:\n{out}");
    }
}

#[test]
fn an_unknown_instruction_turns_promotion_off() {
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq %rdi, -8(%rbp)",
        "    vfmadd231pd %ymm0, %ymm1, %ymm2",
        "    movq -8(%rbp), %rax",
        "    movq %rax, %vt0",
        "    movq %vt0, %rcx",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    assert!(out.contains("movq %rdi, -8(%rbp)") && out.contains("movq -8(%rbp), %rax"), "{out}");
    assert!(!out.contains("%vt"), "temporaries are still lowered:\n{out}");
}

#[test]
fn a_bare_frame_pointer_turns_promotion_off() {
    // Handing %rbp to someone (the debug agent reads the frame through it) means the slots are
    // read from memory behind the compiler's back.
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq %rdi, -8(%rbp)",
        "    movq %rbp, %rdi",
        "    call __dbg_step",
        "    movq -8(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    assert!(out.contains("movq -8(%rbp), %rax"), "{out}");
}

#[test]
fn a_loop_value_survives_the_back_edge() {
    // s and i live around the loop: their registers must be distinct.
    let src = body(&with_epilogue(&[
        "    subq $16, %rsp",
        "    movq $0, -8(%rbp)",
        "    movq $0, -16(%rbp)",
        ".Lfor1:",
        "    movq -16(%rbp), %rax",
        "    cmpq $10, %rax",
        "    setl %al",
        "    movzbq %al, %rax",
        "    cmpq $0, %rax",
        "    je .Lend2",
        "    movq -8(%rbp), %rax",
        "    movq %rax, %vt0",
        "    movq -16(%rbp), %rax",
        "    movq %rax, %rcx",
        "    movq %vt0, %rax",
        "    addq %rcx, %rax",
        "    movq %rax, -8(%rbp)",
        "    addq $1, -16(%rbp)",
        "    jmp .Lfor1",
        ".Lend2:",
        "    movq -8(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8, -16]), Promote::Yes);
    assert!(!out.contains("(%rbp)"), "{out}");
    let reg_of = |pat: &str| -> String {
        let line = out.lines().find(|l| l.contains(pat)).unwrap_or_else(|| panic!("{pat}:\n{out}"));
        line.rsplit(", ").next().unwrap().to_string()
    };
    let s = reg_of("movq $0, %");
    let i_line = out.lines().filter(|l| l.contains("movq $0, %")).nth(1).unwrap();
    let i = i_line.rsplit(", ").next().unwrap().to_string();
    assert_ne!(s, i, "{out}");
    // The temporary may share s's register (s is dead between its read and its store), never
    // i's: i is read again after the temporary is.
    let t = reg_of("movq %rax, %r");
    assert_ne!(t, i, "{out}");
}

// ---- End to end: Sond source through the whole backend. ----

use super::emit_program_g;
use super::testutil::{compile_and_run, parse_and_lower};

/// The emitted text of function `name` alone (its label through its `ret`).
fn function_text(src: &str, name: &str) -> String {
    let (funcs, globals, structs) = parse_and_lower(src, "host");
    let asm = emit_program_g(&globals, &structs, &funcs);
    let start = asm.find(&format!("\n{name}:\n")).unwrap_or_else(|| panic!("{name}:\n{asm}"));
    let rest = &asm[start + 1..];
    let end = rest.find("\n    ret\n").expect("ret") + "\n    ret\n".len();
    rest[..end].to_string()
}

const MIX: &str = "
fn mix(a: u64, b: u64, c: u64, d: u64) -> u64 {
    let x = a ^ b;
    let y = (x << 7) | (x >>> 57);
    let z = y + c * d;
    z ^ (z >>> 33)
}
";

#[test]
fn straight_line_integer_code_has_no_stack_traffic() {
    let f = function_text(&format!("{MIX}\nfn main() -> i64 {{ mix(1, 2, 3, 4) as i64 & 1 }}"), "mix");
    let stack_ops = f
        .lines()
        .filter(|l| l.contains("push") || l.contains("pop"))
        .filter(|l| !l.ends_with("%rbp"))
        .count();
    assert_eq!(stack_ops, 0, "{f}");
    // Every local and parameter is a register: no frame slot is read or written.
    assert!(!f.contains("(%rbp)"), "{f}");
    // A constant shift amount is an immediate, not a trip through %cl.
    assert!(f.contains("shlq $7, %r") && !f.contains("%cl"), "{f}");
}

#[test]
fn straight_line_integer_code_still_computes_the_same() {
    fn mix(a: u64, b: u64, c: u64, d: u64) -> u64 {
        let x = a ^ b;
        let y = x.rotate_left(7);
        let z = y.wrapping_add(c.wrapping_mul(d));
        z ^ (z >> 33)
    }
    let want = mix(0x0123_4567_89AB_CDEF, u64::MAX, 1 << 63, 0xF0E1_D2C3_B4A5_9687);
    let src = format!(
        "{MIX}\nfn main() -> i64 {{ let r = mix(0x0123456789ABCDEF, 0xFFFFFFFFFFFFFFFF, 0x8000000000000000, 0xF0E1D2C3B4A59687); if r == 0x{want:X} {{ 0 }} else {{ 1 }} }}"
    );
    assert_eq!(compile_and_run(&src), 0);
}

#[test]
fn values_live_across_calls_survive_them() {
    // `clobber` writes every allocatable register it can reach through its own locals; the
    // caller keeps eleven values live across the call.
    let src = "
fn clobber(n: i64) -> i64 {
    let a = n + 1; let b = a * 3; let c = b ^ a; let d = c + b; let e = d - a;
    let f = e * e; let g = f + d; let h = g ^ c; let i = h + b; let j = i * a; let k = j + e;
    a + b + c + d + e + f + g + h + i + j + k
}
fn main() -> i64 {
    let a = 1; let b = 2; let c = 3; let d = 4; let e = 5; let f = 6;
    let g = 7; let h = 8; let i = 9; let j = 10; let k = 11;
    let r = clobber(a + k);
    let s = a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8 + i * 9 + j * 10 + k * 11;
    if s == 506 && r == clobber(12) { 0 } else { 1 }
}
";
    assert_eq!(compile_and_run(src), 0);
}

#[test]
fn more_live_values_than_registers_spill_correctly() {
    let mut body = String::new();
    let mut sum = String::from("0");
    let mut want: i64 = 0;
    for v in 0..24 {
        body.push_str(&format!("let v{v} = n * {} + {v};\n", v + 1));
        sum.push_str(&format!(" + v{v} * {}", v + 2));
        want += (3 * (v + 1) + v) * (v + 2);
    }
    let src = format!(
        "fn wide(n: i64) -> i64 {{\n{body}\n{sum}\n}}\nfn main() -> i64 {{ if wide(3) == {want} {{ 0 }} else {{ 1 }} }}"
    );
    assert_eq!(compile_and_run(&src), 0);
}

#[test]
fn loop_carried_values_stay_in_registers() {
    let src = "
fn sum_to(n: i64) -> i64 {
    let s = 0;
    let i = 0;
    while i < n {
        s = s + i * i;
        i = i + 1;
    }
    s
}
fn main() -> i64 { if sum_to(100) == 328350 { 0 } else { 1 } }
";
    assert_eq!(compile_and_run(src), 0);
    let f = function_text(src, "sum_to");
    assert!(!f.contains("(%rbp)"), "{f}");
}

#[test]
fn a_caller_saved_register_is_restored_for_the_caller() {
    // `keep` holds values across a call in callee-saved registers; `use_all` takes the same
    // registers for its own values and must hand them back intact.
    let src = "
fn use_all(n: i64) -> i64 {
    let a = n + 1; let b = n + 2; let c = n + 3; let d = n + 4; let e = n + 5;
    let f = n + 6; let g = n + 7; let h = n + 8; let i = n + 9; let j = n + 10;
    let z = sink(a) + sink(b);
    z + a + b + c + d + e + f + g + h + i + j
}
fn sink(x: i64) -> i64 { x }
fn keep(n: i64) -> i64 {
    let a = n * 2; let b = n * 3; let c = n * 5; let d = n * 7;
    let r = use_all(n);
    a + b + c + d + r
}
fn main() -> i64 { if keep(1) == 87 { 0 } else { 1 } }
";
    assert_eq!(compile_and_run(src), 0);
}

#[test]
fn a_constant_index_is_a_displacement() {
    let src = "fn f(p: i64[8]) -> i64 { p[3] }\nfn g(p: i64[8], v: i64) { p[5] = v }\nfn main() -> i64 { 0 }";
    let f = function_text(src, "f");
    assert!(f.contains("movq 24(%r"), "{f}");
    let g = function_text(src, "g");
    assert!(g.contains(", 40(%r"), "{g}");
    for t in [&f, &g] {
        assert!(!t.contains("pushq %rax") && !t.contains("shlq"), "{t}");
    }
}

#[test]
fn a_variable_index_is_a_scaled_address() {
    let src = "fn f(p: i64[64], i: i64 where 0 <= i && i < 64) -> i64 { p[i] }\nfn g(p: i64[64], i: i64 where 0 <= i && i < 64, v: i64) { p[i] = v }\nfn main() -> i64 { 0 }";
    let f = function_text(src, "f");
    assert!(f.contains(",8), %rax"), "{f}");
    let g = function_text(src, "g");
    assert!(g.contains(",8)\n"), "{g}");
    for t in [&f, &g] {
        assert!(!t.contains("pushq %rax") && !t.contains("shlq"), "{t}");
    }
}

#[test]
fn indexing_through_typed_views_reads_and_writes_exact_elements() {
    // Constant, variable and computed indexes, each element width, signed and unsigned.
    let src = "
fn main() -> i64 {
    let w: i64[8]
    let b: u8[64] = w
    let h: i16[32] = w
    let q: u32[16] = w
    let i = 3
    b[0] = 255
    b[i] = 0x81
    h[i + 2] = -2
    q[i * 2 + 1] = 0xFFFFFFFE
    let ok = b[0] == 255 && b[3] == 0x81 && h[5] == -2 && q[7] == 0xFFFFFFFE && b[i * 2 + 4] == 0xFE && b[1] == 0
    if ok { 0 } else { 1 }
}
";
    assert_eq!(compile_and_run(src), 0);
}

#[test]
fn an_index_assignment_reads_its_index_before_the_value_changes_it() {
    // The value's block assigns the index variable: the store must use the index as it was.
    let src = "
fn main() -> i64 {
    let a: i64[4]
    let i = 1
    a[i] = if i == 1 { i = 2; 7 } else { 9 }
    if a[1] == 7 && a[2] == 0 && i == 2 { 0 } else { 1 }
}
";
    assert_eq!(compile_and_run(src), 0);
}

#[test]
fn atomic_cas_touches_no_callee_saved_register() {
    let src = "fn f(p: i64[1], e: i64, n: i64) -> i64 { atomic_cas64(p, e, n) }\nfn main() -> i64 { 0 }";
    let f = function_text(src, "f");
    for r in ["%rbx", "%r12", "%r13", "%r14"] {
        assert!(!f.contains(r), "{r}:\n{f}");
    }
    let run = "
fn main() -> i64 {
    let w: i64[1]
    w[0] = 5
    let a = 11; let b = 22; let c = 33; let d = 44; let e = 55
    let old = atomic_cas64(w, 5, 9)
    let r = sink(a) + sink(b)
    if old == 5 && w[0] == 9 && a + b + c + d + e + r == 198 { 0 } else { 1 }
}
fn sink(x: i64) -> i64 { x }
";
    assert_eq!(compile_and_run(run), 0);
}

// ---- The peephole over the allocated text. ----

fn peep(lines: &[&'static str]) -> String {
    peephole(&body(&with_epilogue(lines)))
}

#[test]
fn a_copy_through_the_accumulator_becomes_one_move_when_the_accumulator_dies() {
    let out = peep(&["    movq %rdi, %rax", "    movq %rax, %rsi", "    movq $1, %rax", "    addq %rsi, %rax"]);
    assert!(out.contains("    movq %rdi, %rsi\n") && !out.contains("movq %rdi, %rax"), "{out}");
    // Still read afterwards: both moves stay.
    let out = peep(&["    movq %rdi, %rax", "    movq %rax, %rsi", "    addq %rsi, %rax"]);
    assert!(
        out.contains("movq %rdi, %rax\n    movq %rax, %rsi") || out.contains("movq %rdi, %rax\n    addq %rax, %rax"),
        "{out}"
    );
}

#[test]
fn memory_to_memory_and_wide_immediates_to_memory_are_not_formed() {
    let out = peep(&["    movq -8(%rbp), %rax", "    movq %rax, -16(%rbp)", "    movq $0, %rax"]);
    assert!(out.contains("movq -8(%rbp), %rax\n    movq %rax, -16(%rbp)"), "{out}");
    let out = peep(&["    movq $4294967296, %rax", "    movq %rax, -16(%rbp)", "    movq $0, %rax"]);
    assert!(out.contains("movq $4294967296, %rax"), "{out}");
    let out = peep(&["    movq $7, %rax", "    movq %rax, -16(%rbp)", "    movq $0, %rax"]);
    assert!(out.contains("    movq $7, -16(%rbp)\n"), "{out}");
}

#[test]
fn a_zero_extension_after_a_32_bit_load_is_dropped() {
    let out = peep(&["    movl 4(%rsi), %eax", "    movl %eax, %eax"]);
    assert!(!out.contains("movl %eax, %eax"), "{out}");
    // After a 64-bit producer the extension is real.
    let out = peep(&["    movq 4(%rsi), %rax", "    movl %eax, %eax"]);
    assert!(out.contains("movl %eax, %eax"), "{out}");
}

#[test]
fn an_operand_staged_in_rcx_is_used_in_place_when_rcx_dies() {
    let out = peep(&["    movq %rsi, %rax", "    movq CC_M32(%rip), %rcx", "    andq %rcx, %rax"]);
    assert!(out.contains("    andq CC_M32(%rip), %rax\n"), "{out}");
    let out = peep(&["    movq %rsi, %rax", "    movq %rdi, %rcx", "    xorq %rcx, %rax", "    addq %rcx, %rax"]);
    assert!(out.contains("movq %rdi, %rcx\n    xorq %rcx, %rax"), "{out}");
}

#[test]
fn the_peephole_leaves_a_function_it_cannot_model_alone() {
    let src = body(&with_epilogue(&["    movq %rdi, %rax", "    movq %rax, %rsi", "    xgetbv", "    movq $1, %rax"]));
    assert_eq!(peephole(&src), src);
}

#[test]
fn the_peephole_keeps_the_restore_of_a_callee_saved_register() {
    let out = peep(&["    movq %rbx, -24(%rbp)", "    movq $1, %rbx", "    movq %rbx, %rax", "    movq -24(%rbp), %rbx"]);
    assert!(out.contains("movq -24(%rbp), %rbx"), "{out}");
}

// ---- %rcx and %rdx are allocatable between their implicit uses. ----

/// The lines of the first `for`/`while` loop of a function: from its head label through the
/// jump back to it.
fn loop_text(f: &str) -> String {
    let head = f.lines().find(|l| l.starts_with(".Lfor")).expect("a loop").trim_end_matches(':').to_string();
    let start = f.find(&format!("{head}:\n")).unwrap();
    let back = f.find(&format!("jmp {head}\n")).expect("the back edge");
    f[start..back].to_string()
}

#[test]
fn twelve_live_values_get_twelve_registers_including_rcx_and_rdx() {
    let mut lines = vec!["    subq $96, %rsp"];
    let defs: Vec<String> = (1..=12).map(|k| format!("    movq ${k}, -{}(%rbp)", 8 * k)).collect();
    let uses: Vec<String> = (1..=12).map(|k| format!("    addq -{}(%rbp), %rax", 8 * k)).collect();
    let leaked: Vec<&'static str> =
        defs.iter().chain(&uses).map(|s| &*Box::leak(s.clone().into_boxed_str())).collect();
    lines.extend(&leaked[..12]);
    lines.push("    movq $0, %rax");
    lines.extend(&leaked[12..]);
    let src = body(&with_epilogue(&lines));
    let offs: Vec<i32> = (1..=12).map(|k| -8 * k).collect();
    let out = allocate(&src, &cands(&offs), Promote::Yes);
    for k in 1..=12 {
        assert!(!out.contains(&format!(" -{}(%rbp), %rax", 8 * k)), "slot -{} stayed in memory:\n{out}", 8 * k);
    }
    assert!(out.contains("%rcx") && out.contains("%rdx"), "{out}");
}

#[test]
fn a_function_that_returns_in_rdx_keeps_rdx_for_its_return() {
    let mut lines = vec!["    subq $96, %rsp"];
    let defs: Vec<String> = (1..=12).map(|k| format!("    movq ${k}, -{}(%rbp)", 8 * k)).collect();
    let uses: Vec<String> = (1..=12).map(|k| format!("    addq -{}(%rbp), %rax", 8 * k)).collect();
    let leaked: Vec<&'static str> =
        defs.iter().chain(&uses).map(|s| &*Box::leak(s.clone().into_boxed_str())).collect();
    lines.extend(&leaked[..12]);
    lines.push("    movq $0, %rax");
    lines.push("    movq $0, %rdx");
    lines.extend(&leaked[12..]);
    lines.push("    # sond:ret %rdx");
    let src = body(&with_epilogue(&lines));
    let offs: Vec<i32> = (1..=12).map(|k| -8 * k).collect();
    let out = allocate(&src, &cands(&offs), Promote::Yes);
    assert!(!out.contains("addq %rdx, %rax"), "{out}");
}

#[test]
fn rcx_and_rdx_are_not_given_to_values_live_across_their_implicit_writers() {
    // A variable shift reads %cl, `divq` reads and writes %rdx, `syscall` writes %rcx.
    for (insn, reg) in [
        ("    shlq %cl, %rax", "%rcx"),
        ("    divq %rsi", "%rdx"),
        ("    mulq %rsi", "%rdx"),
        ("    cqto", "%rdx"),
        ("    syscall", "%rcx"),
    ] {
        let mut lines = vec!["    subq $96, %rsp"];
        let defs: Vec<String> = (1..=12).map(|k| format!("    movq ${k}, -{}(%rbp)", 8 * k)).collect();
        let uses: Vec<String> = (1..=12).map(|k| format!("    addq -{}(%rbp), %rdi", 8 * k)).collect();
        let leaked: Vec<&'static str> =
            defs.iter().chain(&uses).map(|s| &*Box::leak(s.clone().into_boxed_str())).collect();
        lines.extend(&leaked[..12]);
        lines.push(insn);
        lines.extend(&leaked[12..]);
        let src = body(&with_epilogue(&lines));
        let offs: Vec<i32> = (1..=12).map(|k| -8 * k).collect();
        let out = allocate(&src, &cands(&offs), Promote::Yes);
        assert!(!out.contains(&format!("movq $1, {reg}")) && !out.contains(&format!("addq {reg}, %rdi")), "{insn}:\n{out}");
    }
}

#[test]
fn a_loop_with_twelve_live_values_keeps_them_all_in_registers() {
    let src = "
fn spin(n: i64) -> i64 {
    let a = n + 1; let b = n + 2; let c = n + 3; let d = n + 4; let e = n + 5
    let f = n + 6; let g = n + 7; let h = n + 8; let k = n + 9; let m = n + 10
    let i = 0
    while i < n {
        a = a + b; b = b ^ c; c = c + d; d = d ^ e; e = e + f
        f = f ^ g; g = g + h; h = h ^ k; k = k + m; m = m ^ a
        i = i + 1
    }
    a ^ b ^ c ^ d ^ e ^ f ^ g ^ h ^ k ^ m
}
fn main() -> i64 { if spin(1000) == SPIN { 0 } else { 1 } }
";
    fn spin(n: i64) -> i64 {
        let (mut a, mut b, mut c, mut d, mut e) = (n + 1, n + 2, n + 3, n + 4, n + 5);
        let (mut f, mut g, mut h, mut k, mut m) = (n + 6, n + 7, n + 8, n + 9, n + 10);
        for _ in 0..n {
            a = a.wrapping_add(b); b ^= c; c = c.wrapping_add(d); d ^= e; e = e.wrapping_add(f);
            f ^= g; g = g.wrapping_add(h); h ^= k; k = k.wrapping_add(m); m ^= a;
        }
        a ^ b ^ c ^ d ^ e ^ f ^ g ^ h ^ k ^ m
    }
    let src = src.replace("SPIN", &spin(1000).to_string());
    assert_eq!(compile_and_run(&src), 0);
    let body = loop_text(&function_text(&src, "spin"));
    assert!(!body.contains("(%rbp)"), "a loop value stays in memory:\n{body}");
}

#[test]
fn shifts_divisions_and_multiplies_with_many_live_values_compute_the_same() {
    // Every operator with an implicit %rcx/%rdx operand, amid more live values than the
    // registers that are left, inside a loop and across calls and syscalls.
    let src = "unsafe\n
fn sink(x: i64) -> i64 { x }
fn churn(n: u64) -> u64 {
    let mut a: u64 = n + 1; let mut b: u64 = n * 3 + 7; let mut c: u64 = n ^ 0x5555; let mut d: u64 = n + 0x1234567
    let mut e: u64 = 11; let mut f: u64 = 13; let mut g: u64 = 17; let mut h: u64 = 19
    let mut i: u64 = 0
    while i < n {
        let s = (a + i) & 63
        a = a ^ (b << s)
        b = b + (c >> (s ^ 7))
        c = c + mulhi_u64(a, d)
        d = d ^ (a / (e | 1))
        e = e + (b % (f | 1))
        f = f ^ mullo_u64(g, h)
        g = g + rotl64(h, s)
        h = h ^ addc_u64(a, b, i & 1)
        if (i & 15) == 0 { a = a + sink(b as i64) as u64; let ts: i64[2]; syscall(228, 1, ts) }
        i = i + 1
    }
    a ^ b ^ c ^ d ^ e ^ f ^ g ^ h
}
fn main() -> i64 { if churn(500) == CHURN { 0 } else { 1 } }
";
    fn churn(n: u64) -> u64 {
        let (mut a, mut b, mut c, mut d) = (n + 1, n * 3 + 7, n ^ 0x5555, n + 0x1234567);
        let (mut e, mut f, mut g, mut h) = (11u64, 13u64, 17u64, 19u64);
        for i in 0..n {
            let s = (a.wrapping_add(i)) & 63;
            a ^= b << s;
            b = b.wrapping_add(c >> (s ^ 7));
            c = c.wrapping_add(((a as u128 * d as u128) >> 64) as u64);
            d ^= a / (e | 1);
            e = e.wrapping_add(b % (f | 1));
            f ^= g.wrapping_mul(h);
            g = g.wrapping_add(h.rotate_left(s as u32));
            let carry = (a as u128 + b as u128 + (i & 1) as u128) >> 64;
            h ^= carry as u64;
            if i & 15 == 0 {
                a = a.wrapping_add(b);
            }
        }
        a ^ b ^ c ^ d ^ e ^ f ^ g ^ h
    }
    let src = src.replace("CHURN", &format!("0x{:X}", churn(500)));
    assert_eq!(compile_and_run(&src), 0);
}

#[test]
fn a_computed_right_operand_is_staged_where_the_allocator_chooses_not_in_rcx() {
    let src = "
fn mulx(a: i64, b: i64) -> i64 { (a + 1) * (b ^ 3) }
fn divx(a: i64, b: i64) -> i64 { (a + 1) / (b | 1) }
fn remx(a: u64, b: u64) -> u64 { (a + 7) % (b | 1) }
fn ltx(a: i64, b: i64) -> i64 { if (a + 1) < (b * 3) { 1 } else { 0 } }
fn hix(a: u64, b: u64) -> u64 { mulhi_u64(a + 1, b ^ 5) }
fn main() -> i64 {
    let ok = mulx(4, 6) == 25 && divx(99, 4) == 20 && remx(10, 6) == 3 && ltx(1, 1) == 1 && ltx(5, 1) == 0 && hix(0xFFFFFFFFFFFFFFFE, 0xFFFFFFFFFFFFFFFA) == 0xFFFFFFFFFFFFFFFE
    if ok { 0 } else { 1 }
}
";
    assert_eq!(compile_and_run(src), 0);
    for f in ["mulx", "divx", "remx", "ltx", "hix"] {
        let t = function_text(src, f);
        assert!(!t.contains("%rcx"), "{f}:\n{t}");
    }
}

// ---- Step 2: the accumulator is retargeted, branches test the flags, reloads go. ----

#[test]
fn a_value_computed_in_the_accumulator_for_a_register_is_computed_in_that_register() {
    let out = peep(&[
        "    movq %rdi, %rax",
        "    xorq %rsi, %rax",
        "    rolq $7, %rax",
        "    movq %rax, %r8",
        "    movq %r8, %rax",
    ]);
    assert!(out.contains("    movq %rdi, %r8\n    xorq %rsi, %r8\n    rolq $7, %r8\n"), "{out}");
    // Narrow names follow the register: a compare result materialised through %al.
    let out = peep(&[
        "    movq %rdi, %rax",
        "    cmpq %rsi, %rax",
        "    setl %al",
        "    movzbq %al, %rax",
        "    movq %rax, %r9",
        "    movq %r9, %rax",
    ]);
    assert!(out.contains("setl %r9b\n    movzbq %r9b, %r9\n"), "{out}");
}

#[test]
fn the_accumulator_is_not_retargeted_when_it_cannot_be() {
    // The accumulator is read afterwards.
    let out = peep(&["    movq %rdi, %rax", "    xorq %rsi, %rax", "    movq %rax, %r8", "    addq %r8, %rax"]);
    assert!(!out.contains("xorq %rsi, %r8"), "{out}");
    // The destination is read inside the window.
    let out = peep(&["    movq %rdi, %rax", "    xorq %r8, %rax", "    movq %rax, %r8", "    movq %r8, %rax"]);
    assert!(!out.contains("xorq %r8, %r8"), "{out}");
    // An instruction inside reads %rax implicitly.
    let out = peep(&["    movq %rdi, %rax", "    mulq %rsi", "    movq %rax, %r8", "    movq %r8, %rax"]);
    assert!(out.contains("mulq %rsi") && !out.contains("movq %rdi, %r8"), "{out}");
    // A label inside: a jump can arrive with another %rax.
    let out = peep(&["    movq %rdi, %rax", ".Lx:", "    xorq %rsi, %rax", "    movq %rax, %r8", "    movq %r8, %rax", "    jmp .Lx"]);
    assert!(out.contains("xorq %rsi, %rax") && !out.contains("movq %rdi, %r8"), "{out}");
}

#[test]
fn a_materialised_comparison_that_is_only_branched_on_becomes_a_conditional_jump() {
    let out = peep(&[
        "    cmpq $24, %rbx",
        "    setl %al",
        "    movzbq %al, %rax",
        "    cmpq $0, %rax",
        "    je .Lout",
        "    movq $1, %rax",
        ".Lout:",
        "    movq $0, %rax",
    ]);
    assert!(out.contains("    cmpq $24, %rbx\n    jge .Lout\n"), "{out}");
    let out = peep(&[
        "    cmpq %rsi, %rdi",
        "    setb %al",
        "    movzbq %al, %rax",
        "    cmpq $0, %rax",
        "    jne .Lout",
        "    movq $1, %rax",
        ".Lout:",
        "    movq $0, %rax",
    ]);
    assert!(out.contains("    cmpq %rsi, %rdi\n    jb .Lout\n"), "{out}");
    // The 0/1 value is still read at the target: it stays.
    let out = peep(&[
        "    cmpq %rsi, %rdi",
        "    setb %al",
        "    movzbq %al, %rax",
        "    cmpq $0, %rax",
        "    jne .Lout",
        "    movq $1, %rax",
        ".Lout:",
        "    addq %rax, %rdi",
    ]);
    assert!(out.contains("setb %al"), "{out}");
}

#[test]
fn a_compare_reads_its_register_in_place_of_a_copy_to_the_accumulator() {
    let out = peep(&["    movq %rbx, %rax", "    cmpq $24, %rax", "    jge .Lout", "    movq $1, %rax", ".Lout:", "    movq $0, %rax"]);
    assert!(out.contains("    cmpq $24, %rbx\n    jge .Lout\n"), "{out}");
}

#[test]
fn a_reload_right_after_its_store_and_a_move_to_itself_go() {
    let out = peep(&["    movq %rdi, %rax", "    movq %rax, -24(%rbp)", "    movq -24(%rbp), %rax", "    addq %rsi, %rax"]);
    assert!(!out.contains("movq -24(%rbp), %rax"), "{out}");
    let out = peep(&["    movq %rdi, %r8", "    movq %r8, %r8", "    movq %r8, %rax"]);
    assert!(!out.contains("movq %r8, %r8"), "{out}");
}

#[test]
fn under_pressure_a_long_lived_value_spills_before_short_temporaries() {
    // Twelve values live across the whole function and five temporaries, each live for one
    // instruction in the middle: thirteen values live at once there. Spilling a long-lived
    // value costs one memory operand at each end; spilling a temporary costs a store and a
    // reload in the middle of the work, and frees nothing anywhere else.
    let mut lines: Vec<String> = vec!["    subq $96, %rsp".into()];
    for k in 1..=12 {
        lines.push(format!("    movq ${k}, -{}(%rbp)", 8 * k));
    }
    for t in 0..5 {
        lines.push(format!("    movq ${}, %rax", 100 + t));
        lines.push(format!("    movq %rax, %vt{t}"));
        lines.push(format!("    movq %vt{t}, %rax"));
        lines.push("    addq %rax, %rdi".into());
    }
    for k in 1..=12 {
        lines.push(format!("    addq -{}(%rbp), %rdi", 8 * k));
    }
    let leaked: Vec<&'static str> = lines.iter().map(|s| &*Box::leak(s.clone().into_boxed_str())).collect();
    let src = body(&with_epilogue(&leaked));
    let offs: Vec<i32> = (1..=12).map(|k| -8 * k).collect();
    let out = allocate(&src, &cands(&offs), Promote::Yes);
    let spilled_temp = out.lines().any(|l| l.starts_with("    movq %rax, -") && l.ends_with("(%rbp)"));
    assert!(!spilled_temp, "a temporary went to memory:\n{out}");
}

#[test]
fn a_value_moved_to_the_accumulator_from_a_dying_register_is_worked_on_in_that_register() {
    let out = peep(&[
        "    movq %r9, %rax",
        "    rolq $36, %rax",
        "    movq %rax, -16(%rbp)",
        "    movq $0, %rax",
    ]);
    assert!(out.contains("    rolq $36, %r9\n    movq %r9, -16(%rbp)\n"), "{out}");
    // Still read later: the copy stays.
    let out = peep(&[
        "    movq %r9, %rax",
        "    rolq $36, %rax",
        "    movq %rax, -16(%rbp)",
        "    movq %r9, %rax",
    ]);
    assert!(out.contains("rolq $36, %rax"), "{out}");
}

/// The instructions of a function between its frame setup and its return label.
fn body_insns(f: &str) -> Vec<String> {
    let start = f.find("movq %rsp, %rbp\n").unwrap() + "movq %rsp, %rbp\n".len();
    let end = f.find(".Lret").unwrap();
    f[start..end]
        .lines()
        .filter(|l| l.starts_with("    ") && !(l.contains("subq $") && l.ends_with(", %rsp")))
        .map(|l| l.trim().to_string())
        .collect()
}

#[test]
fn a_leaf_left_operand_is_read_after_a_computed_right_one_instead_of_being_held() {
    let src = "fn f(a: u64, b: u64) -> u64 { a ^ rotl64(b, 1) }\nfn main() -> i64 { if f(6, 1) == 4 { 0 } else { 1 } }";
    assert_eq!(compile_and_run(src), 0);
    let insns = body_insns(&function_text(src, "f"));
    assert!(insns.len() <= 3, "{insns:#?}");
}

#[test]
fn a_zero_extension_right_after_a_32_bit_write_is_dropped() {
    let out = peep(&["    movq %rdi, %r9", "    roll $12, %r9d", "    movl %r9d, %r9d", "    movq %r9, %rax"]);
    assert!(!out.contains("movl %r9d, %r9d"), "{out}");
    let out = peep(&["    movq %rdi, %r9", "    xorl %esi, %r9d", "    movl %r9d, %r9d", "    movl %r9d, %r9d", "    movq %r9, %rax"]);
    assert!(!out.contains("movl %r9d, %r9d"), "{out}");
    // A shift or rotate by %cl may be by zero, which writes nothing: the extension stays.
    let out = peep(&["    movq %rdi, %r9", "    roll %cl, %r9d", "    movl %r9d, %r9d", "    movq %r9, %rax"]);
    assert!(out.contains("movl %r9d, %r9d"), "{out}");
}

#[test]
fn a_bitwise_operation_on_canonical_narrow_values_is_not_re_extended() {
    let src = "
fn x32(a: u32, b: u32) -> u32 { (a ^ b) | (a & b) }
fn r32(a: u32) -> u32 { rotl32(a, 12) }
fn mixed(a: u32, b: i32) -> u32 { a ^ b }
fn main() -> i64 {
    let ok = x32(0xF0F0F0F0, 0x0FF00FF0) == 0xFFF0FFF0 && r32(0x12345678) == 0x45678123 && mixed(1, -1) == 0xFFFFFFFE
    if ok { 0 } else { 1 }
}
";
    assert_eq!(compile_and_run(src), 0);
    for f in ["x32", "r32"] {
        let t = function_text(src, f);
        // The parameters' own extension at entry is required (the caller leaves the upper half
        // undefined); only one after the body's first computation is redundant.
        let is_ext = |l: &str| {
            l.trim().strip_prefix("movl ").is_some_and(|ops| ops.split_once(", ").is_some_and(|(x, y)| x == y))
        };
        let ext = body_insns(&t).iter().skip_while(|l| is_ext(l)).filter(|l| is_ext(l)).count();
        assert_eq!(ext, 0, "{f}:\n{t}");
    }
}

const SUB4: &str = "
fn sub4(a: i64[4], m: i64[4], z: i64[4]) -> i64 {
    let a0 = a[0]
    let a1 = a[1]
    let a2 = a[2]
    let a3 = a[3]
    let m0 = m[0]
    let d0 = a0 - m0 - 0
    let b0 = subb_u64(a0, m0, 0)
    let m1 = m[1]
    let d1 = a1 - m1 - b0
    let b1 = subb_u64(a1, m1, b0)
    let m2 = m[2]
    let d2 = a2 - m2 - b1
    let b2 = subb_u64(a2, m2, b1)
    let m3 = m[3]
    let d3 = a3 - m3 - b2
    let b3 = subb_u64(a3, m3, b2)
    z[0] = d0
    z[1] = d1
    z[2] = d2
    z[3] = d3
    b3
}
fn main() -> i64 {
    let x: i64[4]
    let y: i64[4]
    let r: i64[4]
    x[0] = 0
    x[1] = 0
    x[2] = 0
    x[3] = 1
    y[0] = 1
    y[1] = 0
    y[2] = 0
    y[3] = 0
    let b = sub4(x, y, r)
    let ok1 = b == 0 && r[0] == -1 && r[1] == -1 && r[2] == -1 && r[3] == 0
    x[3] = 0
    let b2 = sub4(x, y, r)
    let ok2 = b2 == 1 && r[0] == -1 && r[1] == -1 && r[2] == -1 && r[3] == -1
    y[0] = 0
    y[3] = 5
    x[3] = 9
    x[1] = 7
    let b3 = sub4(x, y, r)
    let ok3 = b3 == 0 && r[0] == 0 && r[1] == 7 && r[2] == 0 && r[3] == 4
    if ok1 && ok2 && ok3 { 0 } else { 1 }
}
";

#[test]
fn a_borrow_chain_keeps_the_borrow_in_the_carry_flag_from_limb_to_limb() {
    assert_eq!(compile_and_run(SUB4), 0);
    let t = function_text(SUB4, "sub4");
    let count = |m: &str| t.lines().filter(|l| l.trim_start().starts_with(m)).count();
    assert_eq!(count("sbbq "), 3, "{t}");
    assert_eq!(count("negq "), 0, "{t}");
    assert_eq!(count("set"), 1, "only the returned borrow is materialised:\n{t}");
}

#[test]
fn a_sum_and_its_carry_are_not_fused_when_the_carry_in_may_be_more_than_one() {
    let src = "
fn f(a: i64, b: i64, c: i64) -> i64 {
    let s = a + b + c
    let k = addc_u64(a, b, c)
    s + k * 1000
}
fn g(a: i64, b: i64, flag: i64) -> i64 {
    let c = 5
    let mut t = 0
    if flag == 1 {
        let c = addc_u64(a, b, 0)
        t = c
    }
    let s = a + b + c
    let k = addc_u64(a, b, c)
    s + k * 1000 + t
}
fn main() -> i64 {
    let ok = f(1, 2, 5) == 8 && f(-1, 0, 5) == 1004 && f(-1, 1, 0) == 1000 && g(1, 2, 0) == 8 && g(-1, 1, 0) == 1005
    if ok { 0 } else { 1 }
}
";
    assert_eq!(compile_and_run(src), 0);
}

const BORROW_HANDOFF: [&str; 14] = [
    "    movq %rdi, %rax",
    "    subq %rsi, %rax",
    "    movq %rax, -8(%rbp)",
    "    setc %al",
    "    movzbq %al, %rax",
    "    movq %rax, %r9",
    "    movq 8(%rdx), %r8",
    "    movq %r9, %r10",
    "    movq %rcx, %rax",
    "    negq %r10",
    "    sbbq %r8, %rax",
    "    movq %rax, -16(%rbp)",
    "    setc %al",
    "    movzbq %al, %rax",
];

#[test]
fn a_carry_still_in_the_flag_is_not_materialised_and_re_set() {
    let out = peep(&BORROW_HANDOFF);
    assert!(!out.contains("negq"), "{out}");
    assert_eq!(out.matches("setc").count(), 1, "{out}");
    assert!(out.contains("subq %rsi, %r") && out.contains("sbbq %r8, %rax"), "{out}");
}

#[test]
fn a_carry_is_re_set_when_anything_between_may_change_the_flag() {
    let mut lines = BORROW_HANDOFF.to_vec();
    lines[6] = "    addq $8, %rdx";
    let out = peep(&lines);
    assert!(out.contains("negq %r"), "{out}");
    // A label between: another path may reach it with any flag.
    let mut lines = BORROW_HANDOFF.to_vec();
    lines[6] = ".Lmid:";
    let out = peep(&lines);
    assert!(out.contains("negq %r"), "{out}");
    // The negated register still read afterwards.
    let mut lines = BORROW_HANDOFF.to_vec();
    lines[11] = "    movq %r10, -16(%rbp)";
    let out = peep(&lines);
    assert!(out.contains("negq %r10"), "{out}");
}

#[test]
fn a_copy_read_once_right_after_is_read_from_its_source() {
    // A copy chain: the middle register dies.
    let out = peep(&["    movq %rdi, %rsi", "    movq %rsi, %rbx", "    movq %rbx, %rax", "    addq %rdi, %rax"]);
    assert!(!out.contains("%rsi"), "{out}");
    // A load through a copied base that the load overwrites.
    let out = peep(&["    movq %r9, %r8", "    movq 8(%r8), %r8", "    movq %r8, %rax", "    addq %r9, %rax"]);
    assert!(out.contains("8(%r9)") && !out.contains("movq %r9, %r8"), "{out}");
    // The copy is read again later: it stays.
    let out = peep(&["    movq %r9, %r8", "    movq 8(%r8), %rcx", "    movq %r8, %rax", "    addq %rcx, %rax"]);
    assert!(out.contains("8(%r8)") || out.contains("8(%r9)") && out.contains("%r8"), "{out}");
    // The source changes in the second instruction itself: `addq %r8, %r9` reads the copy
    // and writes the source, so reading the source there is still the same value.
    let out = peep(&["    movq %r9, %r8", "    addq %r8, %r9", "    movq %r9, %rax"]);
    assert!(out.contains("addq %r9, %r9") || out.contains("addq %r8, %r9"), "{out}");
}

#[test]
fn a_shift_count_copied_to_rcx_stays_in_cl() {
    let out = peep(&["    movq %rsi, %rcx", "    movq %rdi, %rax", "    rolq %cl, %rax"]);
    assert!(out.contains("rolq %cl, %rax"), "{out}");
}

#[test]
fn a_commutative_operation_works_on_the_operand_that_dies() {
    let out = peep(&[
        "    movq -24(%rbp), %rax",
        "    xorq %rsi, %rax",
        "    movq %rax, -16(%rbp)",
        "    movq $0, %rax",
    ]);
    assert!(out.contains("    xorq -24(%rbp), %rsi\n    movq %rsi, -16(%rbp)\n"), "{out}");
    // Not commutative: stays.
    let out = peep(&["    movq -24(%rbp), %rax", "    subq %rsi, %rax", "    movq %rax, -16(%rbp)", "    movq $0, %rax"]);
    assert!(out.contains("subq %rsi, %rax"), "{out}");
    // The other operand is read again: stays.
    let out = peep(&["    movq -24(%rbp), %rax", "    xorq %rsi, %rax", "    movq %rax, -16(%rbp)", "    movq %rsi, %rax"]);
    assert!(out.contains("xorq %rsi, %rax"), "{out}");
}

#[test]
fn a_32_bit_result_is_computed_by_a_32_bit_operation() {
    let out = peep(&["    movq %rdi, %r9", "    addq %rsi, %r9", "    movl %r9d, %r9d", "    movq %r9, %rax", "    addq $1, %rax"]);
    assert!(out.contains("addl %esi, %r9d") && !out.contains("movl %r9d, %r9d"), "{out}");
    let out = peep(&["    movq %rdi, %r9", "    xorq -8(%rbp), %r9", "    movl %r9d, %r9d", "    movq %r9, %rax", "    addq $1, %rax"]);
    assert!(out.contains("xorl -8(%rbp), %r9d") && !out.contains("movl %r9d, %r9d"), "{out}");
    // The 64-bit operation's flags are read afterwards: stays.
    let out = peep(&["    movq %rdi, %r9", "    addq %rsi, %r9", "    movl %r9d, %r9d", "    setc %al", "    movzbq %al, %rax", "    addq %r9, %rax"]);
    assert!(out.contains("addq %rsi, %r9") && out.contains("movl %r9d, %r9d"), "{out}");
}

#[test]
fn a_value_just_stored_is_read_from_its_register_not_back_from_memory() {
    let out = peep(&[
        "    movq %rdi, %rax",
        "    roll $16, %eax",
        "    movq %rax, -16(%rbp)",
        "    addl -16(%rbp), %esi",
        "    movq -16(%rbp), %rax",
        "    addq %rsi, %rax",
    ]);
    assert!(out.contains("addl %e") && !out.contains("addl -16(%rbp)"), "{out}");
    let out = peep(&["    movq %rdi, -16(%rbp)", "    xorq -16(%rbp), %rsi", "    movq %rsi, %rax"]);
    assert!(out.contains("xorq %rdi, %rsi"), "{out}");
    // A different slot, or a write to the slot: stays.
    let out = peep(&["    movq %rdi, -16(%rbp)", "    xorq -24(%rbp), %rsi", "    movq %rsi, %rax"]);
    assert!(out.contains("xorq -24(%rbp), %rsi"), "{out}");
    let out = peep(&["    movq %rdi, -16(%rbp)", "    addq %rsi, -16(%rbp)", "    movq -16(%rbp), %rax"]);
    assert!(out.contains("addq %rsi, -16(%rbp)"), "{out}");
}

const RELOAD: [&str; 7] = [
    "    movq %rdi, %rax",
    "    roll $16, %eax",
    "    movq %rax, -16(%rbp)",
    "    addl %eax, %esi",
    "    xorq %rsi, %rdx",
    "    movq -16(%rbp), %rax",
    "    addq %rdx, %rax",
];

#[test]
fn a_slot_reloaded_while_its_register_still_holds_it_is_not_reloaded() {
    let out = peep(&RELOAD);
    assert_eq!(out.matches("-16(%rbp)").count(), 1, "only the store:\n{out}");
    let out = peep(&["    movq %rdi, -16(%rbp)", "    movq %rsi, -24(%rbp)", "    addq %rsi, %rdx", "    movq -16(%rbp), %rax", "    xorq -24(%rbp), %rax", "    addq %rdx, %rax"]);
    assert!(out.contains("movq %rdi, %rax") && out.contains("xorq %rsi, %rax"), "{out}");
}

#[test]
fn a_slot_is_reloaded_when_its_register_or_the_slot_may_have_changed() {
    let with = |k: usize, line: &'static str| {
        let mut l = RELOAD.to_vec();
        l.insert(k, line);
        peep(&l)
    };
    let reloads = |out: &str| out.contains("movq -16(%rbp), %r");
    assert!(reloads(&with(5, "    addq $3, %rax")), "the register is written");
    assert!(reloads(&with(5, "    movq %rsi, (%rdx)")), "a store through a pointer");
    assert!(reloads(&with(5, "    movl %esi, -12(%rbp)")), "an overlapping store");
    assert!(reloads(&with(5, "    call g")), "a call");
    assert!(reloads(&with(5, ".Lmid:")), "a label");
    // Frame slots another party reads or writes (a debugger, a spawned thread) are re-read.
    let out = peephole_with(&body(&with_epilogue(&RELOAD)), false);
    assert!(reloads(&out), "{out}");
}

#[test]
fn a_commutative_result_copied_onto_an_operand_is_computed_there() {
    // movq A, %rax ; xorq R, %rax ; movq %rax, R  ->  xorq A, R
    let out = peep(&["    movq %rbx, %rax", "    xorq %rdi, %rax", "    movq %rax, %rdi", "    movq %rdi, %rax", "    addq %rbx, %rax"]);
    assert!(out.contains("xorq %rbx, %rdi") && !out.contains("xorq %rdi, %rax"), "{out}");
    // OPc B, A ; movq A, B  ->  OPc A, B when A dies
    let out = peep(&["    movq %rsi, %rcx", "    rolq $1, %rcx", "    xorq %rdx, %rcx", "    movq %rcx, %rdx", "    movq %rdx, %rax", "    addq %rsi, %rax"]);
    assert!(out.contains("xorq %rcx, %rdx") && !out.contains("movq %rcx, %rdx"), "{out}");
}

const RESTORE: [&str; 7] = [
    "    movq %rdi, %rax",
    "    movq %rax, -16(%rbp)",
    "    addq %rax, %rsi",
    "    rolq $8, %rax",
    "    movq %rax, -16(%rbp)",
    "    movq -24(%rbp), %rax",
    "    addq %rsi, %rax",
];

#[test]
fn a_slot_store_overwritten_before_any_read_goes() {
    let out = peep(&RESTORE);
    assert_eq!(out.matches("-16(%rbp)").count(), 1, "{out}");
    let kept = |k: usize, line: &'static str| {
        let mut l = RESTORE.to_vec();
        l.insert(k, line);
        let out = peep(&l);
        out.matches("movq %rdi, -16(%rbp)").count() + out.matches("movq %rax, -16(%rbp)").count() == 2
    };
    assert!(kept(4, "    addq -16(%rbp), %rsi"), "read in between");
    assert!(kept(3, "    addq (%rdx), %rsi"), "a read through a pointer");
    assert!(kept(3, "    call g"), "a call");
    assert!(kept(3, "    jne .Lret0"), "a jump");
    assert!(kept(3, ".Lmid:"), "a label");
    assert!(kept(3, "    leaq -16(%rbp), %rdx"), "the address is taken");
}

// A frame larger than a page is reserved a page at a time with a probe store in between
// (`subq $4096` / `movq $0, (%rsp)` / `subq $rest`). The callee-saved spills must go below the
// whole frame; placed below the first page only, they land inside the frame's own slots (a stack
// array there overwrites the saved registers, which the epilogue then restores into the caller).
// Seen in a function with `let buf: u8[4096]`: frame 0x1048, spills at -0x1008..-0x1020,
// the buffer at -0x1048..-0x48.
#[test]
fn the_callee_saved_spills_go_below_a_frame_reserved_page_by_page() {
    let src = body(&with_epilogue(&[
        "    subq $4096, %rsp",
        "    movq $0, (%rsp)",
        "    subq $72, %rsp",
        "    movq %rdi, -8(%rbp)",
        "    leaq -4168(%rbp), %rsi",
        "    call g",
        "    movq -8(%rbp), %rax",
    ]));
    let out = allocate(&src, &cands(&[-8]), Promote::Yes);
    let save = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("movq %rbx, -").and_then(|r| r.strip_suffix("(%rbp)")))
        .and_then(|n| n.parse::<i32>().ok())
        .unwrap_or_else(|| panic!("rbx saved in the frame:\n{out}"));
    assert!(save > 4096 + 72, "rbx spill at -{save}(%rbp) is inside the 4168-byte frame:\n{out}");
}

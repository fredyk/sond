// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The 128-bit vector types on AArch64 (`neon.rs`): the same reference model as the x86-64
//! tests (`vector_tests.rs`), run under `qemu-aarch64` on a cross-built static binary, and the
//! instruction each operation lowers to.
//!
//! The run tests need `aarch64-linux-gnu-gcc` and `qemu-aarch64`. Without them they only check
//! the assembly text, unless `SOND_REQUIRE_AARCH64=1` (the NEON script sets it), where a
//! missing tool is a failure, so a green run there means the programs really ran.

use super::aarch64::emit_shared_aarch64_g;
use super::testutil::parse_and_lower;
use super::vector_tests::{I16, L, LANES, U8, U16, U32, U64, ctor, edges, lit};
use std::fmt::Write as _;
use std::process::Command;

fn as_i64(l: L, x: u64) -> i64 {
    if l.signed { l.sext(x) } else { (x & l.mask()) as i64 }
}

struct Case {
    prelude: String,
    body: String,
    lane: L,
    want: Vec<u64>,
    what: String,
}

/// Cases are gathered and run many to a binary: one cross-build and one emulator start for
/// hundreds of checks.
#[derive(Default)]
struct Batch {
    cases: Vec<Case>,
}

impl Batch {
    fn add(&mut self, l: L, prelude: &str, body: &str, want: &[u64], what: &str) {
        self.cases.push(Case {
            prelude: prelude.to_string(),
            body: body.to_string(),
            lane: l,
            want: want.to_vec(),
            what: what.to_string(),
        });
    }

    fn binary(&mut self, l: L, op: &str, f: &dyn Fn(L, u64, u64) -> u64) {
        let n = (128 / l.bits) as usize;
        for seed in 0..3u64 {
            let a = edges(l, n, seed);
            let b = edges(l, n, seed + 5);
            let want: Vec<u64> = a.iter().zip(&b).map(|(&x, &y)| f(l, x, y) & l.mask()).collect();
            let body = format!("    let a = {}\n    let b = {}\n    let r = {op}", ctor(l, 128, &a), ctor(l, 128, &b));
            self.add(l, "", &body, &want, op);
        }
    }

    fn program(cases: &[Case]) -> String {
        let mut preludes: Vec<&str> = Vec::new();
        for c in cases {
            if !c.prelude.is_empty() && !preludes.contains(&c.prelude.as_str()) {
                preludes.push(&c.prelude);
            }
        }
        let mut src = preludes.join("\n");
        src.push('\n');
        for (i, c) in cases.iter().enumerate() {
            let _ = writeln!(src, "pub fn c{i}(k: i64) -> i64 {{\n{}", c.body);
            for k in 0..128 / c.lane.bits {
                let _ = writeln!(src, "    if k == {k} {{ return vlane(r, {k}) }}");
            }
            src.push_str("    0\n}\n");
        }
        src
    }

    fn run(self) {
        for chunk in self.cases.chunks(150) {
            let src = Self::program(chunk);
            let (funcs, globals, _) = parse_and_lower(&src, "shared");
            let asm = emit_shared_aarch64_g(&globals, &funcs);
            assert!(!asm.contains("todo"), "{asm}");
            let Some(out) = run_aarch64(&asm, chunk) else { continue };
            let lines: Vec<&str> = out.lines().collect();
            assert_eq!(lines.len(), chunk.len(), "the binary stopped early:\n{out}");
            for (c, line) in chunk.iter().zip(lines) {
                let want: Vec<String> = c.want.iter().map(|&x| as_i64(c.lane, x).to_string()).collect();
                assert_eq!(line, want.join(" "), "{} on {}:\n{}", c.what, c.lane.ty(128), c.body);
            }
        }
    }
}

fn tool(name: &str) -> bool {
    Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Cross-builds the program with a C driver that prints every lane of every case, runs it, and
/// returns its output; `None` when the tools are missing and not required.
fn run_aarch64(asm: &str, cases: &[Case]) -> Option<String> {
    let have = tool("aarch64-linux-gnu-gcc") && tool("qemu-aarch64");
    if !have {
        assert!(
            std::env::var("SOND_REQUIRE_AARCH64").is_err(),
            "SOND_REQUIRE_AARCH64 is set but aarch64-linux-gnu-gcc or qemu-aarch64 is missing"
        );
        return None;
    }
    let mut c = String::from("#include <stdio.h>\n");
    for i in 0..cases.len() {
        let _ = writeln!(c, "long c{i}(long);");
    }
    c.push_str("int main(void) {\n");
    for (i, case) in cases.iter().enumerate() {
        let n = 128 / case.lane.bits;
        let _ = writeln!(
            c,
            "    for (long k = 0; k < {n}; k++) printf(k ? \" %ld\" : \"%ld\", c{i}(k));\n    printf(\"\\n\");"
        );
    }
    c.push_str("    return 0;\n}\n");
    let dir = std::env::temp_dir();
    let stem = format!("sond_neon_{}_{}", std::process::id(), asm.len());
    let (s, cf, bin) = (dir.join(format!("{stem}.s")), dir.join(format!("{stem}.c")), dir.join(&stem));
    std::fs::write(&s, asm).unwrap();
    std::fs::write(&cf, c).unwrap();
    let st = Command::new("aarch64-linux-gnu-gcc").arg("-static").arg("-O1").arg(&cf).arg(&s).arg("-o").arg(&bin).status().unwrap();
    assert!(st.success(), "the AArch64 program does not build: {}", s.display());
    let out = Command::new("qemu-aarch64").arg(&bin).output().unwrap();
    assert!(out.status.success(), "the AArch64 program failed: {:?}", out);
    for p in [&s, &cf, &bin] {
        let _ = std::fs::remove_file(p);
    }
    Some(String::from_utf8(out.stdout).unwrap())
}

#[test]
fn neon_lanes_compute_what_rust_computes() {
    let mut b = Batch::default();
    for l in LANES {
        b.binary(l, "a + b", &|_, x, y| x.wrapping_add(y));
        b.binary(l, "a - b", &|_, x, y| x.wrapping_sub(y));
        b.binary(l, "a & b", &|_, x, y| x & y);
        b.binary(l, "a | b", &|_, x, y| x | y);
        b.binary(l, "a ^ b", &|_, x, y| x ^ y);
        b.binary(l, "vandnot(a, b)", &|_, x, y| !x & y);
        b.binary(l, "~a + (b - b)", &|_, x, _| !x);
        b.binary(l, "-a + (b - b)", &|_, x, _| x.wrapping_neg());
        if l.bits == 16 || l.bits == 32 {
            b.binary(l, "a * b", &|_, x, y| x.wrapping_mul(y));
        }
        b.binary(l, "vcmpeq(a, b)", &|l, x, y| if x == y { l.mask() } else { 0 });
        b.binary(l, "vcmpeq(a, a & b)", &|l, x, y| if x == (x & y) { l.mask() } else { 0 });
        let gt = |l: L, x: u64, y: u64| if l.signed { l.sext(x) > l.sext(y) } else { (x & l.mask()) > (y & l.mask()) };
        b.binary(l, "vcmpgt(a, b)", &move |l, x, y| if gt(l, x, y) { l.mask() } else { 0 });
        b.binary(l, "vselect(vcmpgt(a, b), a, b)", &move |l, x, y| if gt(l, x, y) { x } else { y });
    }
    b.binary(I16, "vmulhi(a, b)", &|l, x, y| ((l.sext(x) * l.sext(y)) >> 16) as u64);
    b.binary(U16, "vmulhi(a, b)", &|_, x, y| (x * y) >> 16);
    for seed in 0..3 {
        let (x, y) = (edges(U32, 4, seed), edges(U32, 4, seed + 3));
        let want = [x[0] * y[0], x[2] * y[2]];
        b.add(U64, "", &format!("    let r = vmul_even({}, {})", ctor(U32, 128, &x), ctor(U32, 128, &y)), &want, "vmul_even");
    }
    b.run();
}

#[test]
fn neon_shifts_and_rotates_match_rust() {
    let mut b = Batch::default();
    let pre = "fn count(x: i64) -> i64 { x }";
    for l in [U16, I16, U32, U64] {
        let n = (128 / l.bits) as usize;
        let a = edges(l, n, 1);
        let v = ctor(l, 128, &a);
        let sh = |c: u32, right: bool| -> Vec<u64> {
            a.iter()
                .map(|&x| match (right, l.signed) {
                    (false, _) => x << c,
                    (true, true) => (l.sext(x) >> c) as u64,
                    (true, false) => (x & l.mask()) >> c,
                })
                .collect()
        };
        for c in [0, 1, l.bits / 2 - 1, l.bits - 1] {
            b.add(l, "", &format!("    let r = {v} << {c}"), &sh(c, false), "<<");
            b.add(l, "", &format!("    let r = {v} >> {c}"), &sh(c, true), ">>");
        }
        for c in [3u32, l.bits + 2] {
            let m = c % l.bits;
            b.add(l, pre, &format!("    let r = {v} << count({c})"), &sh(m, false), "<< var");
            b.add(l, pre, &format!("    let r = {v} >> count({c})"), &sh(m, true), ">> var");
        }
        if l.signed {
            continue;
        }
        for c in [0i64, 1, 7, 8, 12, 16, 24, 25, 32, 40, -3] {
            let r = c.rem_euclid(l.bits as i64) as u32;
            let rot = |x: u64, k: u32| if k == 0 { x & l.mask() } else { ((x << k) | ((x & l.mask()) >> (l.bits - k))) & l.mask() };
            let left: Vec<u64> = a.iter().map(|&x| rot(x, r)).collect();
            let right: Vec<u64> = a.iter().map(|&x| rot(x, (l.bits - r) % l.bits)).collect();
            b.add(l, "", &format!("    let r = vrotl({v}, {c})"), &left, "vrotl");
            b.add(l, "", &format!("    let r = vrotr({v}, {c})"), &right, "vrotr");
        }
    }
    b.run();
}

#[test]
fn neon_lane_moves_match_the_model() {
    let mut b = Batch::default();
    for (l, p) in [
        (U32, vec![3usize, 2, 1, 0]),
        (U32, vec![1, 2, 3, 0]),
        (U64, vec![1, 0]),
        (U16, vec![7, 6, 5, 4, 3, 2, 1, 0]),
        (I16, vec![1, 0, 3, 2, 5, 4, 7, 6]),
        (U8, (0..16).rev().collect()),
    ] {
        let a = edges(l, p.len(), 4);
        let want: Vec<u64> = p.iter().map(|&i| a[i]).collect();
        let ps: Vec<String> = p.iter().map(|x| x.to_string()).collect();
        b.add(l, "", &format!("    let r = vshuffle({}, [{}])", ctor(l, 128, &a), ps.join(", ")), &want, "vshuffle");
    }
    for l in LANES {
        let h = (128 / l.bits) as usize;
        let (a, c) = (edges(l, h, 6), edges(l, h, 9));
        let (va, vc) = (ctor(l, 128, &a), ctor(l, 128, &c));
        let lo: Vec<u64> = (0..h / 2).flat_map(|i| [a[i], c[i]]).collect();
        let hi: Vec<u64> = (0..h / 2).flat_map(|i| [a[h / 2 + i], c[h / 2 + i]]).collect();
        b.add(l, "", &format!("    let r = vunpacklo({va}, {vc})"), &lo, "vunpacklo");
        b.add(l, "", &format!("    let r = vunpackhi({va}, {vc})"), &hi, "vunpackhi");
        for k in [0, 1, h / 2, h - 1, h] {
            let cat: Vec<u64> = c.iter().chain(&a).copied().collect();
            let want: Vec<u64> = (0..h).map(|i| cat[i + k]).collect();
            b.add(l, "", &format!("    let r = valignr({va}, {vc}, {k})"), &want, "valignr");
        }
        for k in [0, h / 2, h - 1] {
            let mut w = a.clone();
            w[k] = 0x5A5A_5A5A_5A5A_5A5A & l.mask();
            b.add(l, "", &format!("    let r = vwith_lane({va}, {k}, 0x5A5A5A5A5A5A5A5A)"), &w, "vwith_lane");
        }
        let ty = l.ty(128);
        for x in [0u64, u64::MAX, 1 << (l.bits - 1), 0x1234_5678_9ABC_DEF0] {
            let w = vec![x & l.mask(); h];
            b.add(l, "", &format!("    let r = {ty}_splat({})", lit(l, x)), &w, "splat const");
            b.add(l, "fn id(x: i64) -> i64 { x }", &format!("    let r = {ty}_splat(id({}))", lit(U64, x)), &w, "splat var");
        }
        let args: Vec<String> = (0..h).map(|i| format!("id({})", lit(l, a[i]))).collect();
        b.add(l, "fn id(x: i64) -> i64 { x }", &format!("    let r = {ty}({})", args.join(", ")), &a, "built");
        // Bytes 3.. of a u8 view, little-endian.
        let lb = l.bits as usize / 8;
        let want: Vec<u64> = (0..h).map(|i| (0..lb).fold(0u64, |acc, j| acc | (((3 + i * lb + j) as u64) << (8 * j)))).collect();
        let body = format!("    let m: u8[64]\n    for i in 0..64 {{ m[i] = i }}\n    let r = {ty}_load(m, 3)");
        b.add(l, "", &body, &want, "load");
        let body = format!(
            "    let m: u8[64]\n    for i in 0..64 {{ m[i] = 200 }}\n    vstore(m, 5, {va})\n\
             \x20   if m[4] != 200 {{ return 1 }}\n    if m[21] != 200 {{ return 2 }}\n    let r = {ty}_load(m, 5)"
        );
        b.add(l, "", &body, &a, "store");
    }
    // Casts, a vector `if`, a loop, and vector parameters and results across a call.
    let a = [0x0302_0100u64, 0x0706_0504, 0x0B0A_0908, 0x0F0E_0D0C];
    b.add(U8, "", &format!("    let r = {} as u8x16", ctor(U32, 128, &a)), &(0..16).collect::<Vec<_>>(), "cast");
    let mix = "fn mix(p: i64, a: u32x4, q: i64, b: u32x4) -> u32x4 { a + b + u32x4_splat(p * 10 + q) }";
    b.add(U32, mix, "    let r = mix(7, u32x4(1, 2, 3, 4), 2, u32x4(10, 20, 30, 40))", &[83, 94, 105, 116], "call");
    let body = "    let mut acc = u32x4_splat(0)\n    let step = u32x4(1, 2, 3, 4)\n    let mut i = 0\n\
                \x20   for i < 10 { acc = acc + step\n i = i + 1 }\n    let r = if i == 10 { acc } else { step }";
    b.add(U32, "", body, &[10, 20, 30, 40], "loop and if");
    b.run();
}

#[test]
fn cpu_has_avx2_is_zero_and_an_avx2_function_is_a_trap_on_aarch64() {
    let (funcs, globals, _) = parse_and_lower(
        "#[target_feature(avx2)]\nfn w(x: i64) -> i64 { vlane(u32x8_splat(x), 7) }\n\
         pub fn f(x: i64) -> i64 { if cpu_has_avx2() { w(x) } else { x } }",
        "shared",
    );
    let asm = emit_shared_aarch64_g(&globals, &funcs);
    let w = &asm[asm.find("\nw:\n").expect("w")..];
    assert!(w.lines().nth(2).unwrap().trim().starts_with("brk"), "{asm}");
    assert!(asm.contains("    mov x0, #0\n    cbz x0"), "{asm}");
}

fn neon_asm(body: &str, ret: &str) -> String {
    let src = format!("pub fn f(a: u32x4, b: u32x4, c: u16x8, d: u16x8, e: u64x2, g: u8x16) -> {ret} {{ {body} }}");
    let (funcs, globals, _) = parse_and_lower(&src, "shared");
    emit_shared_aarch64_g(&globals, &funcs)
}

#[test]
fn each_operation_lowers_to_its_neon_instruction() {
    for (src, ret, insn) in [
        ("a + b", "u32x4", "add v0.4s, v0.4s, v1.4s"),
        ("e - e", "u64x2", "sub v0.2d"),
        ("c * d", "u16x8", "mul v0.8h"),
        ("a ^ b", "u32x4", "eor v0.16b"),
        ("vandnot(a, b)", "u32x4", "bic v0.16b, v1.16b, v0.16b"),
        ("a << 7", "u32x4", "shl v0.4s, v0.4s, #7"),
        ("a >>> 25", "u32x4", "ushr v0.4s, v0.4s, #25"),
        ("(c as i16x8) >> 3", "i16x8", "sshr v0.8h, v0.8h, #3"),
        ("vrotl(a, 16)", "u32x4", "rev32 v0.8h"),
        ("vrotl(e, 32)", "u64x2", "rev64 v0.4s"),
        ("vrotl(a, 7)", "u32x4", "sri v1.4s, v0.4s, #25"),
        ("vshuffle(a, [3, 2, 1, 0])", "u32x4", "tbl v0.16b"),
        ("vunpacklo(a, b)", "u32x4", "zip1 v0.4s"),
        ("vunpackhi(g, g)", "u8x16", "zip2 v0.16b"),
        ("valignr(a, b, 1)", "u32x4", "ext v0.16b, v1.16b, v0.16b, #4"),
        ("vmulhi(c, d)", "u16x8", "umull2 v3.4s"),
        ("vmul_even(a, b)", "u64x2", "umull v0.2d"),
        ("vcmpgt(a, b)", "u32x4", "cmhi v0.4s"),
        ("vcmpgt(c as i16x8, d as i16x8)", "i16x8", "cmgt v0.8h"),
        ("vselect(a, a, b)", "u32x4", "bsl v0.16b"),
        ("vwith_lane(a, 2, 9)", "u32x4", "mov v0.s[2], w0"),
        ("u32x4_splat(vlane(a, 3))", "u32x4", "dup v0.4s, w0"),
    ] {
        let asm = neon_asm(src, ret);
        assert!(asm.lines().any(|l| l.trim().starts_with(insn)), "no `{insn}` for `{src}`:\n{asm}");
        let f = &asm[asm.find("\nf:\n").unwrap()..];
        assert!(!f.lines().any(|l| l.trim().starts_with("b.") || l.trim().starts_with("cb")), "a branch in `{src}`:\n{f}");
    }
}

#[test]
fn vector_parameters_arrive_in_v_registers_and_integers_in_x_registers() {
    let asm = neon_asm("vlane(a, 0) + vlane(g, 1) + 0", "i64");
    let f = &asm[asm.find("\nf:\n").unwrap()..];
    for st in ["stur q0", "stur q1", "stur q2", "stur q3", "stur q4", "stur q5"] {
        assert!(f.contains(st), "no `{st}`:\n{f}");
    }
    assert!(!f.contains("stur x0"), "an integer register stored for a vector parameter:\n{f}");
}

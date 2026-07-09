// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The SIMD vector types on x86-64: every operation computes, lane for lane, what Rust computes
//! on the same edge values (the run tests: the expected lanes come from a reference model written
//! with Rust's own wrapping integer methods, never from a table), and lowers to the instruction
//! it is meant to (the codegen tests). The 256-bit (AVX2) programs run only where the CPU has
//! AVX2; elsewhere they are still assembled.

use super::testutil::{compile_and_capture, parse_and_lower};
use super::*;

/// A lane type of the reference model.
#[derive(Clone, Copy)]
pub(super) struct L {
    pub(super) bits: u32,
    pub(super) signed: bool,
    pub(super) name: &'static str,
}

pub(super) const U8: L = L { bits: 8, signed: false, name: "u8" };
pub(super) const U16: L = L { bits: 16, signed: false, name: "u16" };
pub(super) const I16: L = L { bits: 16, signed: true, name: "i16" };
pub(super) const U32: L = L { bits: 32, signed: false, name: "u32" };
pub(super) const U64: L = L { bits: 64, signed: false, name: "u64" };
pub(super) const LANES: [L; 5] = [U8, U16, I16, U32, U64];

impl L {
    pub(super) fn mask(self) -> u64 {
        if self.bits == 64 { u64::MAX } else { (1u64 << self.bits) - 1 }
    }
    /// The lane's value as Sond reads it out with `vlane` (sign-extended for i16).
    fn show(self, x: u64) -> String {
        let x = x & self.mask();
        if self.signed {
            ((x as i64) << (64 - self.bits) >> (64 - self.bits)).to_string()
        } else {
            x.to_string()
        }
    }
    pub(super) fn sext(self, x: u64) -> i64 {
        ((x as i64) << (64 - self.bits)) >> (64 - self.bits)
    }
    pub(super) fn ty(self, total_bits: u32) -> String {
        format!("{}x{}", self.name, total_bits / self.bits)
    }
}

/// Edge lanes: zero, one, all ones, the sign bit, the largest positive, and irregular patterns.
pub(super) fn edges(l: L, n: usize, seed: u64) -> Vec<u64> {
    let base = [
        0,
        1,
        u64::MAX,
        1u64 << (l.bits - 1),
        (1u64 << (l.bits - 1)) - 1,
        0x0123_4567_89AB_CDEF,
        0xF0E1_D2C3_B4A5_9687,
        0x8000_0001_8000_0001,
        2,
        0x5555_5555_5555_5555,
    ];
    (0..n)
        .map(|i| {
            let k = (i as u64).wrapping_mul(7).wrapping_add(seed) as usize % base.len();
            base[k].rotate_left((seed as u32).wrapping_mul(13).wrapping_add(i as u32)) & l.mask()
        })
        .collect()
}

pub(super) fn lit(l: L, x: u64) -> String {
    format!("0x{:X}", x & l.mask())
}

pub(super) fn ctor(l: L, total: u32, xs: &[u64]) -> String {
    let v: Vec<String> = xs.iter().map(|&x| lit(l, x)).collect();
    format!("{}({})", l.ty(total), v.join(", "))
}

/// Runs `body` (which binds the vector `r`) inside `main` (or an AVX2 function) and returns
/// the lanes of `r` as printed.
fn run_lanes(l: L, total: u32, prelude: &str, body: &str) -> Option<Vec<String>> {
    let n = total / l.bits;
    let mut prints = String::new();
    for k in 0..n {
        prints.push_str(&format!("    print_int(vlane(r, {k}))\n    print(\"\\n\")\n"));
    }
    let src = if total == 256 {
        if !std::is_x86_feature_detected!("avx2") {
            // Assemble it all the same: the encoding must be right even where it cannot run.
            let (funcs, globals, structs) = parse_and_lower(
                &format!(
                    "{prelude}\n#[target_feature(avx2)]\nfn k() -> i64 {{\n{body}\n{prints}    0\n}}\n\
                     fn main() -> i64 {{ if cpu_has_avx2() {{ k() }} else {{ 0 }} }}\n"
                ),
                "host",
            );
            let asm = emit_program_g(&globals, &structs, &funcs);
            assemble_only(&asm);
            return None;
        }
        format!(
            "{prelude}\n#[target_feature(avx2)]\nfn k() -> i64 {{\n{body}\n{prints}    0\n}}\n\
             fn main() -> i64 {{ if cpu_has_avx2() {{ k() }} else {{ 99 }} }}\n"
        )
    } else {
        format!("{prelude}\nfn main() -> i64 {{\n{body}\n{prints}    0\n}}\n")
    };
    let out = compile_and_capture(&src);
    Some(out.lines().map(str::to_string).collect())
}

fn assemble_only(asm: &str) {
    let dir = std::env::temp_dir();
    // Unique per call: parallel tests can assemble sources of the same length, and a shared
    // name lets one test read or delete another test's file.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let stem = format!(
        "sond_vec_asm_{}_{}_{}",
        std::process::id(),
        asm.len(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let s = dir.join(format!("{stem}.s"));
    let o = dir.join(format!("{stem}.o"));
    std::fs::write(&s, asm).unwrap();
    let st = std::process::Command::new("cc").arg("-c").arg(&s).arg("-o").arg(&o).status().unwrap();
    assert!(st.success(), "the AVX2 program does not assemble");
    let _ = std::fs::remove_file(&s);
    let _ = std::fs::remove_file(&o);
}

fn check(l: L, total: u32, prelude: &str, body: &str, want: &[u64], what: &str) {
    if let Some(got) = run_lanes(l, total, prelude, body) {
        let want: Vec<String> = want.iter().map(|&x| l.show(x)).collect();
        assert_eq!(got, want, "{what} on {}:\n{body}", l.ty(total));
    }
}

/// Lane-wise binary operation `a OP b` against the model, for every lane type it exists for.
fn binary_case(total: u32, l: L, op: &str, f: &dyn Fn(L, u64, u64) -> u64) {
    let n = (total / l.bits) as usize;
    for seed in 0..3u64 {
        let a = edges(l, n, seed);
        let b = edges(l, n, seed + 5);
        let want: Vec<u64> = a.iter().zip(&b).map(|(&x, &y)| f(l, x, y) & l.mask()).collect();
        let body = format!("    let a = {}\n    let b = {}\n    let r = {op}", ctor(l, total, &a), ctor(l, total, &b));
        check(l, total, "", &body, &want, op);
    }
}

#[test]
fn lane_arithmetic_and_logic_match_wrapping_rust() {
    for total in [128, 256] {
        for l in LANES {
            binary_case(total, l, "a + b", &|_, x, y| x.wrapping_add(y));
            binary_case(total, l, "a - b", &|_, x, y| x.wrapping_sub(y));
            binary_case(total, l, "a & b", &|_, x, y| x & y);
            binary_case(total, l, "a | b", &|_, x, y| x | y);
            binary_case(total, l, "a ^ b", &|_, x, y| x ^ y);
            binary_case(total, l, "vandnot(a, b)", &|_, x, y| !x & y);
            binary_case(total, l, "~a + (b - b)", &|_, x, _| !x);
            binary_case(total, l, "-a + (b - b)", &|_, x, _| x.wrapping_neg());
            if l.bits == 16 || l.bits == 32 {
                binary_case(total, l, "a * b", &|_, x, y| x.wrapping_mul(y));
            }
        }
    }
}

#[test]
fn mulhi_and_mul_even_match_widening_rust() {
    for total in [128, 256] {
        binary_case(total, I16, "vmulhi(a, b)", &|l, x, y| ((l.sext(x) * l.sext(y)) >> 16) as u64);
        binary_case(total, U16, "vmulhi(a, b)", &|_, x, y| (x * y) >> 16);
        let n = (total / 32) as usize;
        for seed in 0..3 {
            let a = edges(U32, n, seed);
            let b = edges(U32, n, seed + 3);
            let want: Vec<u64> = (0..n / 2).map(|i| a[2 * i] * b[2 * i]).collect();
            let body = format!("    let r = vmul_even({}, {})", ctor(U32, total, &a), ctor(U32, total, &b));
            check(U64, total, "", &body, &want, "vmul_even");
        }
    }
}

#[test]
fn shifts_by_a_constant_and_by_a_variable_match_rust() {
    for total in [128, 256] {
        for l in [U16, I16, U32, U64] {
            let n = (total / l.bits) as usize;
            let a = edges(l, n, 1);
            for c in [0, 1, l.bits / 2 - 1, l.bits - 1] {
                let shl: Vec<u64> = a.iter().map(|&x| x << c).collect();
                let lshr: Vec<u64> = a.iter().map(|&x| (x & l.mask()) >> c).collect();
                let shr: Vec<u64> = if l.signed {
                    a.iter().map(|&x| (l.sext(x) >> c) as u64).collect()
                } else {
                    lshr.clone()
                };
                let v = ctor(l, total, &a);
                check(l, total, "", &format!("    let r = {v} << {c}"), &shl, "<<");
                check(l, total, "", &format!("    let r = {v} >> {c}"), &shr, ">>");
                check(l, total, "", &format!("    let r = {v} >>> {c}"), &lshr, ">>>");
            }
            // A variable count is taken modulo the lane width.
            for c in [3u32, l.bits + 2] {
                let m = c % l.bits;
                let shl: Vec<u64> = a.iter().map(|&x| x << m).collect();
                let shr: Vec<u64> = if l.signed {
                    a.iter().map(|&x| (l.sext(x) >> m) as u64).collect()
                } else {
                    a.iter().map(|&x| (x & l.mask()) >> m).collect()
                };
                let v = ctor(l, total, &a);
                let pre = format!("fn count(x: i64) -> i64 {{ x }}");
                check(l, total, &pre, &format!("    let r = {v} << count({c})"), &shl, "<< var");
                check(l, total, &pre, &format!("    let r = {v} >> count({c})"), &shr, ">> var");
            }
        }
    }
}

#[test]
fn rotates_match_rust_rotate_for_every_lowering() {
    for total in [128, 256] {
        for l in [U16, U32, U64] {
            let n = (total / l.bits) as usize;
            let a = edges(l, n, 2);
            // 8/16/24 take the byte shuffle, 32 on u64 the dword swap, the rest shift + or.
            for c in [0i64, 1, 7, 8, 12, 16, 24, 25, 32, 40, -3] {
                let r = c.rem_euclid(l.bits as i64) as u32;
                let rot = |x: u64, k: u32| -> u64 {
                    let x = x & l.mask();
                    if k == 0 { x } else { ((x << k) | (x >> (l.bits - k))) & l.mask() }
                };
                let left: Vec<u64> = a.iter().map(|&x| rot(x, r)).collect();
                let right: Vec<u64> = a.iter().map(|&x| rot(x, (l.bits - r) % l.bits)).collect();
                let v = ctor(l, total, &a);
                check(l, total, "", &format!("    let r = vrotl({v}, {c})"), &left, "vrotl");
                check(l, total, "", &format!("    let r = vrotr({v}, {c})"), &right, "vrotr");
            }
        }
    }
}

fn shuffle_case(total: u32, l: L, p: &[usize]) {
    let n = (total / l.bits) as usize;
    let a = edges(l, n, 4);
    let want: Vec<u64> = p.iter().map(|&i| a[i]).collect();
    let ps: Vec<String> = p.iter().map(|x| x.to_string()).collect();
    let body = format!("    let r = vshuffle({}, [{}])", ctor(l, total, &a), ps.join(", "));
    check(l, total, "", &body, &want, "vshuffle");
}

#[test]
fn shuffles_move_the_lanes_the_pattern_names() {
    shuffle_case(128, U32, &[3, 2, 1, 0]);
    shuffle_case(128, U32, &[1, 2, 3, 0]);
    shuffle_case(128, U32, &[0, 0, 2, 2]);
    shuffle_case(128, U64, &[1, 0]);
    shuffle_case(128, U64, &[1, 1]);
    shuffle_case(128, U16, &[7, 6, 5, 4, 3, 2, 1, 0]);
    shuffle_case(128, I16, &[1, 0, 3, 2, 5, 4, 7, 6]);
    shuffle_case(128, U8, &[15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0]);
    shuffle_case(128, U8, &[3, 0, 1, 2, 7, 4, 5, 6, 11, 8, 9, 10, 15, 12, 13, 14]);
    // 256-bit: in-lane (vpshufd), across lanes (vpermd, vpermq), bytes within each half.
    shuffle_case(256, U32, &[1, 2, 3, 0, 5, 6, 7, 4]);
    shuffle_case(256, U32, &[7, 6, 5, 4, 3, 2, 1, 0]);
    shuffle_case(256, U64, &[3, 2, 1, 0]);
    shuffle_case(256, U64, &[2, 3, 0, 1]);
    let bytes: Vec<usize> = (0..32).map(|i| (i / 16) * 16 + 15 - i % 16).collect();
    shuffle_case(256, U8, &bytes);
}

#[test]
fn unpack_and_align_interleave_like_the_model() {
    for total in [128, 256] {
        for l in LANES {
            let n = (total / l.bits) as usize;
            let h = n / (total as usize / 128);
            let a = edges(l, n, 6);
            let b = edges(l, n, 9);
            let (va, vb) = (ctor(l, total, &a), ctor(l, total, &b));
            // Per 128-bit half: lo interleaves the low halves, hi the high halves.
            let mut lo = Vec::new();
            let mut hi = Vec::new();
            for half in 0..n / h {
                let base = half * h;
                for i in 0..h / 2 {
                    lo.extend([a[base + i], b[base + i]]);
                    hi.extend([a[base + h / 2 + i], b[base + h / 2 + i]]);
                }
            }
            check(l, total, "", &format!("    let r = vunpacklo({va}, {vb})"), &lo, "vunpacklo");
            check(l, total, "", &format!("    let r = vunpackhi({va}, {vb})"), &hi, "vunpackhi");
            for k in [0, 1, h / 2, h - 1, h] {
                let mut want = Vec::new();
                for half in 0..n / h {
                    let base = half * h;
                    let cat: Vec<u64> = b[base..base + h].iter().chain(&a[base..base + h]).copied().collect();
                    want.extend((0..h).map(|i| cat[i + k]));
                }
                check(l, total, "", &format!("    let r = valignr({va}, {vb}, {k})"), &want, "valignr");
            }
        }
    }
}

#[test]
fn comparisons_and_select_are_lane_masks() {
    for total in [128, 256] {
        for l in LANES {
            binary_case(total, l, "vcmpeq(a, a & b)", &|l, x, y| if x == (x & y) { l.mask() } else { 0 });
            binary_case(total, l, "vcmpeq(a, b)", &|l, x, y| if x == y { l.mask() } else { 0 });
            binary_case(total, l, "vcmpgt(a, b)", &|l, x, y| {
                let gt = if l.signed { l.sext(x) > l.sext(y) } else { (x & l.mask()) > (y & l.mask()) };
                if gt { l.mask() } else { 0 }
            });
            binary_case(total, l, "vselect(vcmpgt(a, b), a, b)", &|l, x, y| {
                let gt = if l.signed { l.sext(x) > l.sext(y) } else { (x & l.mask()) > (y & l.mask()) };
                if gt { x } else { y }
            });
            binary_case(total, l, "vselect(a, b, ~b)", &|_, x, y| (y & x) | (!y & !x));
        }
    }
}

#[test]
fn lanes_are_read_written_built_and_splat() {
    for total in [128, 256] {
        for l in LANES {
            let n = (total / l.bits) as usize;
            let a = edges(l, n, 3);
            let ty = l.ty(total);
            // Built at run time from values read out of a view (pinsr), not from a constant.
            let args: Vec<String> = (0..n).map(|i| format!("t[{i}]")).collect();
            let feat = if total == 256 { "#[target_feature(avx2)]\n" } else { "" };
            let pre = format!("{feat}fn build(t: i64[32]) -> {ty} {{ {ty}({}) }}", args.join(", "));
            let mut fill = String::from("    let t: i64[32] = 0\n");
            for (i, &x) in a.iter().enumerate() {
                fill.push_str(&format!("    t[{i}] = {}\n", lit(l, x)));
            }
            check(l, total, &pre, &format!("{fill}    let r = build(t)"), &a, "built");
            for k in [0, n / 2 - 1, n / 2, n - 1] {
                let mut w = a.clone();
                w[k] = 0x5A5A_5A5A_5A5A_5A5A & l.mask();
                let body = format!("    let r = vwith_lane({}, {k}, 0x5A5A5A5A5A5A5A5A)", ctor(l, total, &a));
                check(l, total, "", &body, &w, "vwith_lane");
            }
            for x in [0u64, 1, u64::MAX, 1 << (l.bits - 1), 0x1234_5678_9ABC_DEF0] {
                let w = vec![x & l.mask(); n];
                check(l, total, "", &format!("    let r = {ty}_splat({})", lit(l, x)), &w, "splat const");
                let pre = "fn id(x: i64) -> i64 { x }";
                check(l, total, pre, &format!("    let r = {ty}_splat(id({}))", lit(U64, x)), &w, "splat var");
            }
        }
    }
}

#[test]
fn loads_and_stores_move_the_bytes_of_a_view() {
    // A u8 view filled with 0, 1, 2, ..; a load at byte 3 reads bytes 3..19 little-endian.
    for total in [128u32, 256] {
        let nbytes = total as usize / 8;
        for l in [U8, U16, U32, U64] {
            let ty = l.ty(total);
            let lb = l.bits as usize / 8;
            let want: Vec<u64> = (0..nbytes / lb)
                .map(|i| (0..lb).fold(0u64, |acc, j| acc | (((3 + i * lb + j) as u64) << (8 * j))))
                .collect();
            let body = format!(
                "    let m: u8[64] = 0\n    for i in 0..64 {{ m[i] = i }}\n    let r = {ty}_load(m, 3)"
            );
            check(l, total, "", &body, &want, "load from u8[]");
            // Store at byte 5 then reload at 5: the same lanes; bytes 4 and 5+N keep theirs.
            let a = edges(l, nbytes / lb, 7);
            let body = format!(
                "    let m: u8[64] = 0\n    for i in 0..64 {{ m[i] = 200 }}\n    vstore(m, 5, {})\n\
                 \x20   if m[4] != 200 {{ return 1 }}\n    if m[{}] != 200 {{ return 2 }}\n    let r = {ty}_load(m, 5)",
                ctor(l, total, &a),
                5 + nbytes
            );
            check(l, total, "", &body, &a, "store to u8[]");
        }
        // Typed views: element index, not byte offset.
        let n = total as usize / 32;
        let want: Vec<u64> = (0..n as u64).map(|i| 1000 + 2 + i).collect();
        let body = format!(
            "    let w: u32[16] = 0\n    for i in 0..16 {{ w[i] = 1000 + i }}\n    let r = u32x{n}_load(w, 2)"
        );
        check(U32, total, "", &body, &want, "load from u32[]");
        let n = total as usize / 64;
        let a = edges(U64, n, 1);
        let body = format!(
            "    let q: u64[8] = 0\n    vstore(q, 3, {})\n    let r = u64x{n}_load(q, 3)",
            ctor(U64, total, &a)
        );
        check(U64, total, "", &body, &a, "u64[] round trip");
    }
}

#[test]
fn casts_reinterpret_the_same_bytes() {
    let a = [0x0302_0100u64, 0x0706_0504, 0x0B0A_0908, 0x0F0E_0D0C];
    let want: Vec<u64> = (0..16).collect();
    check(U8, 128, "", &format!("    let r = {} as u8x16", ctor(U32, 128, &a)), &want, "u32x4 as u8x16");
    let want = [0x0706_0504_0302_0100u64, 0x0F0E_0D0C_0B0A_0908];
    check(U64, 128, "", &format!("    let r = {} as u64x2", ctor(U32, 128, &a)), &want, "u32x4 as u64x2");
}

#[test]
fn vectors_cross_calls_loops_and_branches() {
    // Parameters mixed with f64 and integers, a vector result, values live across calls.
    let pre = "fn mix(k: i64, a: u32x4, f: f64, b: u32x4, j: i64) -> u32x4 {\n\
               \x20   let s = (f * 2.0) as i64\n\
               \x20   a + b + u32x4_splat(k * 100 + j * 10 + s)\n}\n\
               fn noise(x: i64) -> i64 { print(\"\") \n x }";
    let body = "    let a = u32x4(1, 2, 3, 4)\n    let b = u32x4(10, 20, 30, 40)\n\
                \x20   let keep = a ^ b\n    let n = noise(7)\n\
                \x20   let r = mix(n, a, 1.5, b, 2) + keep - keep";
    check(U32, 128, pre, body, &[734, 745, 756, 767], "call with mixed arguments");
    // A loop over a mutable vector, and an `if` whose value is a vector.
    let body = "    let mut acc = u32x4_splat(0)\n    let step = u32x4(1, 2, 3, 4)\n\
                \x20   let mut i = 0\n    for i < 10 { acc = acc + step\n i = i + 1 }\n\
                \x20   let r = if i == 10 { acc } else { step }";
    check(U32, 128, "", body, &[10, 20, 30, 40], "loop and if");
}

#[test]
fn more_live_vectors_than_registers_spill_and_reload() {
    // 24 vectors live at once: more than the 16 registers.
    let n = 24;
    let mut body = String::new();
    for i in 0..n {
        body.push_str(&format!("    let v{i} = u32x4_splat({}) + u32x4(0, 1, 2, 3)\n", i * 3 + 1));
    }
    let sum: Vec<String> = (0..n).map(|i| format!("v{i}")).collect();
    body.push_str(&format!("    let r = {}\n", sum.join(" + ")));
    let s: u64 = (0..n as u64).map(|i| i * 3 + 1).sum();
    let want: Vec<u64> = (0..4).map(|k| s + k * n as u64).collect();
    check(U32, 128, "", &body, &want, "24 live vectors");
    check(U32, 256, "", &body.replace("u32x4", "u32x8").replace("u32x8(0, 1, 2, 3)", "u32x8(0, 1, 2, 3, 4, 5, 6, 7)"),
        &(0..8).map(|k| s + k * n as u64).collect::<Vec<_>>(), "24 live 256-bit vectors");
}

#[test]
fn halves_of_a_256_bit_vector_move_like_the_model() {
    let a: Vec<u64> = (1..=8).collect();
    let b: Vec<u64> = (11..=18).collect();
    let (va, vb) = (ctor(U32, 256, &a), ctor(U32, 256, &b));
    for (lo, hi) in [(0usize, 1usize), (1, 0), (2, 3), (3, 0), (1, 2)] {
        let half = |s: usize| -> Vec<u64> {
            let src = if s < 2 { &a } else { &b };
            src[(s % 2) * 4..(s % 2) * 4 + 4].to_vec()
        };
        let want: Vec<u64> = half(lo).into_iter().chain(half(hi)).collect();
        check(U32, 256, "", &format!("    let r = vperm128({va}, {vb}, {lo}, {hi})"), &want, "vperm128");
    }
    let body = format!("    let r = vcombine(vhi128({va}), vlo128({vb}))");
    let want: Vec<u64> = a[4..].iter().chain(&b[..4]).copied().collect();
    check(U32, 256, "", &body, &want, "vcombine of halves");
}

#[test]
fn cpu_has_avx2_tells_the_truth_and_dispatches() {
    let out = compile_and_capture("fn main() -> i64 { print_int(cpu_has_avx2())\n print_int(cpu_has_avx2())\n 0 }");
    let want = if std::is_x86_feature_detected!("avx2") { "11" } else { "00" };
    assert_eq!(out, want);
    // One program, two paths: the AVX2 one where it runs, the SSE one elsewhere, same answer.
    let src = "#[target_feature(avx2)]\nfn wide(x: i64) -> i64 {\n\
               \x20   let v = u32x8_splat(x) + u32x8(0, 1, 2, 3, 4, 5, 6, 7)\n\
               \x20   vlane(v, 7) + vlane(v, 0)\n}\n\
               fn narrow(x: i64) -> i64 {\n\
               \x20   let a = u32x4_splat(x) + u32x4(0, 1, 2, 3)\n\
               \x20   let b = u32x4_splat(x) + u32x4(4, 5, 6, 7)\n\
               \x20   vlane(b, 3) + vlane(a, 0)\n}\n\
               fn main() -> i64 {\n    let r = if cpu_has_avx2() { wide(20) } else { narrow(20) }\n\
               \x20   print_int(r)\n    0\n}\n";
    assert_eq!(compile_and_capture(src), "47");
}

// ── codegen: the instruction each operation is meant to become ─────────────────────────────

fn asm_of(src: &str) -> String {
    let (funcs, globals, structs) = parse_and_lower(src, "host");
    emit_program_g(&globals, &structs, &funcs)
}

fn body_of<'a>(asm: &'a str, f: &str) -> &'a str {
    let start = asm.find(&format!("\n{f}:\n")).expect("function label");
    let rest = &asm[start + 1..];
    let end = rest.find("\n    ret\n").map_or(rest.len(), |e| e + 9);
    &rest[..end]
}

fn sse(op_src: &str, ret: &str) -> String {
    let src = format!("fn f(a: u32x4, b: u32x4, c: u16x8, d: u16x8, e: u64x2, g: u8x16) -> {ret} {{ {op_src} }}\nfn main() -> i64 {{ 0 }}");
    body_of(&asm_of(&src), "f").to_string()
}

#[track_caller]
fn has(asm: &str, insn: &str) {
    assert!(asm.lines().any(|l| l.trim().starts_with(insn)), "no `{insn}` in:\n{asm}");
}

#[test]
fn each_operation_lowers_to_its_sse_instruction() {
    for (src, ret, insn) in [
        ("a + b", "u32x4", "paddd"),
        ("a - b", "u32x4", "psubd"),
        ("a * b", "u32x4", "pmulld"),
        ("c * d", "u16x8", "pmullw"),
        ("e + e", "u64x2", "paddq"),
        ("g + g", "u8x16", "paddb"),
        ("a & b", "u32x4", "pand"),
        ("a | b", "u32x4", "por"),
        ("a ^ b", "u32x4", "pxor"),
        ("vandnot(a, b)", "u32x4", "pandn"),
        ("a << 7", "u32x4", "pslld $7"),
        ("a >>> 25", "u32x4", "psrld $25"),
        ("(c as i16x8) >> 3", "i16x8", "psraw $3"),
        ("vrotl(a, 16)", "u32x4", "pshufb"),
        ("vrotl(a, 7)", "u32x4", "pslld $7"),
        ("vrotl(e, 32)", "u64x2", "pshufd $177"),
        ("vshuffle(a, [3, 2, 1, 0])", "u32x4", "pshufd $27"),
        ("vshuffle(g, [15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0])", "u8x16", "pshufb"),
        ("vunpacklo(a, b)", "u32x4", "punpckldq"),
        ("vunpackhi(e, e)", "u64x2", "punpckhqdq"),
        ("valignr(a, b, 1)", "u32x4", "palignr $4"),
        ("vmulhi(c, d)", "u16x8", "pmulhuw"),
        ("vmul_even(a, b)", "u64x2", "pmuludq"),
        ("vcmpeq(a, b)", "u32x4", "pcmpeqd"),
        ("vcmpgt(e, e)", "u64x2", "pcmpgtq"),
        ("vselect(a, a, b)", "u32x4", "pandn"),
        ("vwith_lane(a, 2, 9)", "u32x4", "pinsrd $2"),
        ("u32x4_splat(vlane(a, 3))", "u32x4", "pextrd $3"),
    ] {
        let asm = sse(src, ret);
        has(&asm, insn);
        assert!(!asm.contains("%vx") && !asm.contains("%ymm"), "unallocated or 256-bit in an SSE function:\n{asm}");
        assert!(!asm.lines().any(|l| l.trim().starts_with('v') && !l.trim().starts_with("vz")), "VEX in an SSE function:\n{asm}");
    }
}

#[test]
fn an_avx2_function_is_vex_encoded_and_clears_the_upper_halves() {
    let src = "#[target_feature(avx2)]\nfn f(a: u32x8, b: u32x8, x: i64) -> i64 {\n\
               \x20   let c = vperm128(a + b, vrotl(a, 8), 1, 2)\n\
               \x20   let d = vshuffle(c, [7, 6, 5, 4, 3, 2, 1, 0]) ^ u32x8_splat(x)\n\
               \x20   print_int(vlane(d, 5))\n    vlane(vshuffle(d as u64x4, [3, 2, 1, 0]) as u32x8, 0)\n}\n\
               #[target_feature(avx2)]\nfn g(x: i64) -> i64 { f(u32x8_splat(1), u32x8_splat(2), x) }\n\
               fn main() -> i64 { if cpu_has_avx2() { g(3) } else { 0 } }";
    let asm = asm_of(src);
    let f = body_of(&asm, "f");
    for insn in ["vpaddd", "vpshufb", "vperm2i128", "vpermd", "vpermq", "vpbroadcastd", "vpxor", "vextracti128"] {
        has(f, insn);
    }
    assert!(f.contains("%ymm"), "no 256-bit register:\n{f}");
    let lines: Vec<&str> = f.lines().map(str::trim).collect();
    for (i, l) in lines.iter().enumerate() {
        if l.starts_with("call ") || *l == "ret" {
            assert_eq!(lines[i - 1], "vzeroupper", "no vzeroupper before `{l}`:\n{f}");
        }
        // No legacy-SSE vector instruction (the SSE/AVX transition stall).
        assert!(!(l.starts_with('p') && l.contains("%xmm")) && !l.starts_with("movdq"), "legacy SSE `{l}`");
    }
    let main = body_of(&asm, "sond_start");
    assert!(!main.contains("vzeroupper"), "the SSE caller needs no vzeroupper:\n{main}");
}

#[test]
fn spills_are_aligned_frame_slots_and_vectors_survive_a_call() {
    let src = "fn g() -> i64 { 1 }\nfn f(a: u32x4) -> u32x4 { let b = a + a\n let k = g()\n b + u32x4_splat(k) }\nfn main() -> i64 { 0 }";
    let f = body_of(&asm_of(src), "f").to_string();
    let spill = f.lines().find(|l| l.contains("movdqu %xmm") && l.contains("(%rbp)")).unwrap_or_else(|| panic!("no spill across the call:\n{f}"));
    let off: i64 = spill.split(", ").nth(1).unwrap().trim_end_matches("(%rbp)").parse().unwrap();
    assert_eq!(off % 16, 0, "spill slot {off} not 16-aligned:\n{f}");
    let frame = f.lines().find_map(|l| l.trim().strip_prefix("subq $").and_then(|r| r.strip_suffix(", %rsp")).map(|n| n.parse::<i64>().unwrap())).unwrap();
    assert_eq!(frame % 16, 0);
    assert!(-off <= frame, "spill slot {off} outside the frame of {frame}:\n{f}");
}

#[test]
fn constant_vectors_are_aligned_rodata() {
    let asm = asm_of("fn f() -> u32x4 { u32x4(1, 2, 3, 4) }\n#[target_feature(avx2)]\nfn g() -> u32x8 { u32x8_splat(7) }\nfn main() -> i64 { 0 }");
    let i = asm.find(".Lvconst0:").expect("a constant");
    let before = &asm[..i];
    assert!(before.trim_end().ends_with(".p2align 4") || before.trim_end().ends_with(".p2align 5"), "{asm}");
    assert!(asm.contains(".p2align 5"), "the 256-bit constant is not 32-aligned:\n{asm}");
}

#[test]
fn no_lowering_branches_on_a_lane() {
    // Constant time: the vector part of a kernel emits no conditional jump of its own.
    let src = "fn f(a: u32x4, b: u32x4, c: u16x8) -> u32x4 {\n\
               \x20   let m = vcmpgt(a, b)\n    let s = vselect(m, a, b)\n\
               \x20   let t = vrotl(s, 7) ^ vrotr(s, 13) ^ (s >>> 3)\n\
               \x20   let u = vmulhi(c, c) as u32x4\n    vshuffle(t + u, [1, 0, 3, 2]) - vmul_even(a, b) as u32x4\n}\n\
               fn main() -> i64 { 0 }";
    let f = body_of(&asm_of(src), "f").to_string();
    assert!(!f.lines().any(|l| l.trim().starts_with('j')), "a jump in branch-free vector code:\n{f}");
}

/// Seventeen 256-bit values rotated round after round: more than the registers, the shape of
/// the ChaCha20 state.
fn pressure_src() -> String {
    let mut s = String::from("#[target_feature(avx2)]\nfn f(x: i64) -> i64 {\n");
    for i in 0..17 {
        s.push_str(&format!("    let mut v{i} = u32x8_splat(x + {i})\n"));
    }
    s.push_str("    let mut r = 0\n    for r < 4 {\n");
    for i in 0..17 {
        let j = (i + 1) % 17;
        s.push_str(&format!("        v{i} = (v{i} ^ vrotl(v{j}, 7)) + v{j}\n"));
    }
    s.push_str("        r = r + 1\n    }\n");
    let sum: Vec<String> = (0..17).map(|i| format!("v{i}")).collect();
    s.push_str(&format!("    vlane({}, 3)\n}}\n", sum.join(" + ")));
    s.push_str("fn main() -> i64 { if cpu_has_avx2() { print_int(f(5)) }\n 0 }\n");
    s
}

#[test]
fn a_spilled_value_is_read_in_place_but_never_by_a_shift_by_an_immediate() {
    let asm = asm_of(&pressure_src());
    let f = body_of(&asm, "f");
    // Some source operand is read straight from its slot ...
    assert!(
        f.lines().any(|l| l.trim().starts_with("vp") && !l.contains("vmovdqu") && l.contains("(%rbp), %ymm")),
        "no spilled source read in place:\n{f}"
    );
    // ... but not by `vpslld $k, mem, reg`: that form exists only as AVX-512 (EVEX), and the
    // assembler would emit it, faulting with SIGILL on an AVX2 machine.
    for l in f.lines().map(str::trim) {
        let shift = ["vpsll", "vpsrl", "vpsra"].iter().any(|p| l.starts_with(p));
        assert!(!(shift && l.contains("$") && l.contains("(%rbp)")), "an AVX-512-only shift: `{l}`");
    }
}

/// The ChaCha20 double round on 16 rows (u32x8 under avx2, u32x4 in legacy SSE), ten times: sixteen live values plus the
/// rotation temporaries, more than the registers.
fn chacha_rows_src(avx2: bool) -> String {
    let (attr, ty) = if avx2 { ("#[target_feature(avx2)]\n", "u32x8") } else { ("", "u32x4") };
    let mut s = format!("{attr}fn f(x: i64) -> i64 {{\n");
    for i in 0..16 {
        s.push_str(&format!("    let mut v{i} = {ty}_splat(x * {} + {i})\n", i + 1));
    }
    s.push_str("    let mut r = 0\n    for r < 10 {\n");
    let qr = |s: &mut String, a: usize, b: usize, c: usize, d: usize| {
        for (x, y, z, k) in [(a, b, d, 16), (c, d, b, 12), (a, b, d, 8), (c, d, b, 7)] {
            s.push_str(&format!("        v{x} = v{x} + v{y}\n        v{z} = vrotl(v{z} ^ v{x}, {k})\n"));
        }
    };
    for q in [(0, 4, 8, 12), (1, 5, 9, 13), (2, 6, 10, 14), (3, 7, 11, 15), (0, 5, 10, 15), (1, 6, 11, 12), (2, 7, 8, 13), (3, 4, 9, 14)] {
        qr(&mut s, q.0, q.1, q.2, q.3);
    }
    s.push_str("        r = r + 1\n    }\n");
    // The transpose step that follows the rounds: `p` feeds both halves, so it stays live
    // while the first half is computed.
    let wide = if avx2 { "u64x4" } else { "u64x2" };
    s.push_str(&format!(
        "    let p = vunpacklo(v0, v1) as {wide}\n    let q = vunpacklo(v2, v3) as {wide}\n    let w0 = vunpacklo(p, q) as {ty}\n    let w1 = vunpackhi(p, q) as {ty}\n"
    ));
    let sum: Vec<String> = (0..16).map(|i| format!("v{i}")).collect();
    s.push_str(&format!("    vlane({}, 3) ^ vlane(w1, 1) ^ (vlane(w0, 2) << 1)\n}}\n", sum.join(" ^ ")));
    if avx2 {
        s.push_str("fn main() -> i64 { if cpu_has_avx2() { print_int(f(9)) }\n 0 }\n");
    } else {
        s.push_str("fn main() -> i64 { print_int(f(9))\n 0 }\n");
    }
    s
}

#[test]
fn short_temporaries_stay_in_registers_and_the_result_is_exact() {
    for avx2 in [true, false] {
        short_temporaries_case(avx2);
    }
}

fn short_temporaries_case(avx2: bool) {
    let src = chacha_rows_src(avx2);
    let store = if avx2 { "vmovdqu %ymm" } else { "movdqu %xmm" };
    let asm = asm_of(&src);
    let f = body_of(&asm, "f");
    let lines: Vec<&str> = f.lines().map(str::trim).collect();
    // A value stored to a slot is still in the register it was stored from: the very next
    // instruction reads it there, not from the slot.
    for w in lines.windows(2) {
        if let Some(a) = w[0].strip_prefix(store) {
            let slot = a.split(", ").nth(1).unwrap_or("");
            assert!(!(slot.ends_with("(%rbp)") && w[1].contains(slot)), "stored and read back at once:\n{}\n{}", w[0], w[1]);
        }
    }
    // A slot written and never read back from memory held a value that lived only until the
    // next instruction (read from the register it was stored from): a spill that freed nothing.
    for l in &lines {
        if let Some(a) = l.strip_prefix(store) {
            let slot = a.split(", ").nth(1).unwrap_or("");
            let read = lines.iter().any(|m| m.contains(slot) && !m.starts_with(store));
            assert!(read, "`{slot}` is written and never read:\n{f}");
        }
    }
    let out = compile_and_capture(&src);
    if !avx2 || std::is_x86_feature_detected!("avx2") {
        let mut v: Vec<u32> = (0..16u32).map(|i| 9 * (i + 1) + i).collect();
        let qr = |v: &mut Vec<u32>, a: usize, b: usize, c: usize, d: usize| {
            for (x, y, z, k) in [(a, b, d, 16), (c, d, b, 12), (a, b, d, 8), (c, d, b, 7)] {
                v[x] = v[x].wrapping_add(v[y]);
                v[z] = (v[z] ^ v[x]).rotate_left(k);
            }
        };
        for _ in 0..10 {
            for q in [(0, 4, 8, 12), (1, 5, 9, 13), (2, 6, 10, 14), (3, 7, 11, 15), (0, 5, 10, 15), (1, 6, 11, 12), (2, 7, 8, 13), (3, 4, 9, 14)] {
                qr(&mut v, q.0, q.1, q.2, q.3);
            }
        }
        // Every lane of a row holds the same value, so w0 = w1 = [v0, v1, v2, v3] per 128 bits.
        let want = v.iter().fold(0u32, |a, &x| a ^ x) as i64 ^ v[1] as i64 ^ ((v[2] as i64) << 1);
        assert_eq!(out, want.to_string());
    }
}

/// Found porting a ChaCha20 kernel to `u32x4`: a legacy
/// SSE function whose spilled values are read in place (`pxor -0x200(%rbp), %xmm12`) faults
/// with SIGSEGV (#GP) when it is called with the stack 8 bytes off 16-byte alignment, which
/// happens whenever the call is an argument of another call: `add(1, f(9))` evaluates `1`,
/// pushes it, and only then calls `f`. vecalloc's fold assumes "the frame stays 16-byte
/// aligned"; at this call site it does not. VEX forms take any address and are not affected.
#[test]
fn a_legacy_sse_kernel_called_inside_an_argument_list_does_not_fault() {
    let src = chacha_rows_src(false).replace(
        "fn main() -> i64 { print_int(f(9))\n 0 }\n",
        "fn add(a: i64, b: i64) -> i64 { a + b }\n\
         fn main() -> i64 { print_int(f(9))\n print(\" \")\n print_int(add(1, f(9)) - 1)\n 0 }\n",
    );
    let f = body_of(&asm_of(&src), "f").to_string();
    let folded = f
        .lines()
        .map(str::trim)
        .any(|l| l.starts_with('p') && l.contains("(%rbp), %xmm"));
    let out = compile_and_capture(&src);
    let parts: Vec<&str> = out.split(' ').collect();
    assert_eq!(
        parts.len(),
        2,
        "the call inside the argument list died (folded stack operand in f: {folded}); output: {out:?}"
    );
    assert_eq!(parts[0], parts[1], "add(1, f(9)) - 1 differs from f(9)");
}

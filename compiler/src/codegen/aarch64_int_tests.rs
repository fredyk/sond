// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Narrow and unsigned integers on AArch64 (`aarch64_int.rs`): each program is cross-built,
//! RUN under qemu and its printed answers compared with the x86-64 semantics they must match:
//! a narrow result kept at its width after each operation, unsigned compare / divide / shift,
//! sign or zero extension on loads and parameters, and casts between widths.
//!
//! Needs SONDC_AARCH64_CC and SONDC_AARCH64_RUN; without them only the assembly text is checked,
//! unless `SOND_REQUIRE_AARCH64=1`, where a missing tool is a failure.

use super::emit_shared_aarch64_g;
use crate::codegen::testutil::parse_and_lower;

fn asm(src: &str) -> String {
    let (funcs, globals, _structs) = parse_and_lower(src, "shared");
    emit_shared_aarch64_g(&globals, &funcs)
}

/// The tool named by `var`, or None when it is not configured (a failure under
/// `SOND_REQUIRE_AARCH64=1`).
fn tool(var: &str) -> Option<String> {
    let v = std::env::var(var).ok().filter(|v| !v.is_empty());
    if v.is_none() && std::env::var("SOND_REQUIRE_AARCH64").is_ok_and(|r| r == "1") {
        panic!("{var} is not set and SOND_REQUIRE_AARCH64=1");
    }
    v
}

/// Assembles `src` with the C `main_c`, runs it under qemu and returns its stdout.
fn run(tag: &str, src: &str, main_c: &str) -> Option<String> {
    let a = asm(src);
    let cc = tool("SONDC_AARCH64_CC")?;
    let qemu = tool("SONDC_AARCH64_RUN")?;
    let scratch = crate::scratch::Scratch::new(&format!("a64i-{tag}"));
    let dir = scratch.path();
    std::fs::write(dir.join("f.s"), &a).unwrap();
    std::fs::write(dir.join("m.c"), main_c).unwrap();
    let out = std::process::Command::new(&cc)
        .current_dir(dir)
        .args(["-static", "f.s", "m.c", "-o", "t"])
        .output()
        .unwrap();
    assert!(out.status.success(), "assembling {tag}: {}\n{a}", String::from_utf8_lossy(&out.stderr));
    let out = std::process::Command::new(&qemu).arg(dir.join("t")).output().unwrap();
    assert!(out.status.success(), "{tag} crashed: {:?}", out.status);
    Some(String::from_utf8(out.stdout).unwrap())
}

/// Each `(call, want)`: `call` is C over the library's exports, all declared
/// `long long f(long long, long long)`, and prints as one `long long`.
fn check(tag: &str, src: &str, calls: &[(&str, i64)], needles: &[&str]) {
    let a = asm(src);
    for n in needles {
        assert!(a.contains(n), "{tag}: `{n}` is missing:\n{a}");
    }
    let mut names: Vec<&str> = calls.iter().map(|(c, _)| c.split('(').next().unwrap()).collect();
    names.sort();
    names.dedup();
    let mut main_c = String::from("#include <stdio.h>\n");
    for n in &names {
        main_c.push_str(&format!("long long {n}(long long, long long);\n"));
    }
    main_c.push_str("int main(void) {\n");
    for (c, _) in calls {
        main_c.push_str(&format!("  printf(\"%lld\\n\", (long long)({c}));\n"));
    }
    main_c.push_str("  return 0;\n}\n");
    if let Some(out) = run(tag, src, &main_c) {
        let got: Vec<&str> = out.lines().collect();
        for (i, (c, want)) in calls.iter().enumerate() {
            assert_eq!(got.get(i).copied(), Some(want.to_string().as_str()), "{tag}: {c}\n{a}");
        }
    }
}

#[test]
fn narrow_arithmetic_wraps_at_its_width() {
    check(
        "wrap",
        "pub wrapping fn add8(a: u8, b: u8) -> i64 { (a + b) as i64 }\n\
         pub wrapping fn addi8(a: i8, b: i8) -> i64 { (a + b) as i64 }\n\
         pub wrapping fn mul16(a: u16, b: u16) -> i64 { (a * b) as i64 }\n\
         pub wrapping fn muli32(a: i32, b: i32) -> i64 { (a * b) as i64 }\n\
         pub wrapping fn sub32(a: u32, b: u32) -> i64 { (a - b) as i64 }\n\
         pub wrapping fn sq8(a: u8, b: u8) -> i64 { let c = a * a\n let d: u8 = c + b\n (d as i64) * 1000 + c as i64 }",
        &[
            ("add8(506, 10)", 4),
            ("addi8(127, 1)", -128),
            ("mul16(65535, 65535)", 1),
            ("muli32(50000, 50000)", -1794967296),
            ("sub32(1, 2)", 4294967295),
            ("sq8(16, 300)", 44000),
        ],
        &["uxtb w0, w0", "sxtb x0, w0", "uxth w0, w0", "sxtw x0, w0", "mov w0, w0"],
    );
}

#[test]
fn parameters_are_sign_or_zero_extended_on_entry() {
    check(
        "params",
        "pub fn sx16(a: i16, b: i64) -> i64 { a as i64 }\n\
         pub fn zx16(a: u16, b: i64) -> i64 { a as i64 }\n\
         pub fn sx32(a: i32, b: i64) -> i64 { a as i64 }\n\
         pub fn zx32(a: u32, b: i64) -> i64 { a as i64 }\n\
         pub fn sx8(a: i8, b: i64) -> i64 { a as i64 }",
        &[
            ("sx16(98304, 0)", -32768),
            ("zx16(-1, 0)", 65535),
            ("sx32(6442450944LL, 0)", -2147483648),
            ("zx32(-1, 0)", 4294967295),
            ("sx8(200, 0)", -56),
        ],
        &[],
    );
}

#[test]
fn casts_between_widths_truncate_and_extend() {
    check(
        "casts",
        "pub wrapping fn c8(x: i64, y: i64) -> i64 { ((x as u8) as i64) + ((x as i8) as i64) * 1000 }\n\
         pub fn c32(x: i64, y: i64) -> i64 { ((x as i32) as u32) as i64 }\n\
         pub fn c16(x: i64, y: i64) -> i64 { ((x as u16) as i16) as i64 }\n\
         pub fn cu(x: i64, y: i64) -> i64 { ((x as i8) as u64) as i64 }",
        &[("c8(200, 0)", -55800), ("c32(-1, 0)", 4294967295), ("c16(40000, 0)", -25536), ("cu(-1, 0)", -1)],
        &[],
    );
}

#[test]
fn unsigned_comparisons_use_the_unsigned_conditions() {
    let body = "{ let mut k = 0\n if a < b { k = k + 1 }\n if a <= b { k = k + 2 }\n \
                if a > b { k = k + 4 }\n if a >= b { k = k + 8 }\n k }";
    let src = format!(
        "pub wrapping fn cu64(a: u64, b: u64) -> i64 {body}\n\
         pub wrapping fn cs64(a: i64, b: i64) -> i64 {body}\n\
         pub wrapping fn cu32(a: u32, b: u32) -> i64 {body}\n\
         pub wrapping fn ci8(a: i8, b: i8) -> i64 {body}\n\
         pub wrapping fn cmix(a: i32, b: u32) -> i64 {body}"
    );
    check(
        "ucmp",
        &src,
        &[("cu64(-1, 1)", 12), ("cs64(-1, 1)", 3), ("cu32(-1, 1)", 12), ("ci8(255, 1)", 3), ("cmix(-1, 1)", 12)],
        &["cset x0, lo", "cset x0, ls", "cset x0, hi", "cset x0, hs", "cset x0, lt"],
    );
}

#[test]
fn unsigned_division_and_remainder_use_udiv() {
    check(
        "udiv",
        "pub fn du64(a: u64, b: u64) -> i64 requires { b != 0 } { (a / b) as i64 }\n\
         pub fn ru64(a: u64, b: u64) -> i64 requires { b != 0 } { (a % b) as i64 }\n\
         pub fn du32(a: u32, b: u32) -> i64 requires { b != 0 } { (a / b) as i64 }\n\
         pub wrapping fn di8(a: i8, b: i8) -> i64 requires { b != 0 } { (a / b) as i64 }\n\
         pub fn ri16(a: i16, b: i16) -> i64 requires { b != 0 } { (a % b) as i64 }\n\
         pub fn dmix(a: i32, b: u32) -> i64 requires { b != 0 } { (a / b) as i64 }",
        &[
            ("du64(-1, 2)", 9223372036854775807),
            ("ru64(-1, 10)", 5),
            ("du32(-1, 2)", 2147483647),
            ("di8(-128, -1)", -128),
            ("ri16(-7, 3)", -1),
            ("dmix(-2, 2)", 4294967295),
        ],
        &["udiv x0, x0, x1", "udiv x2, x0, x1"],
    );
}

#[test]
fn shifts_follow_the_left_operands_signedness_and_width() {
    check(
        "shifts",
        "pub fn shr8(a: u8, n: i64) -> i64 { (a >> n) as i64 }\n\
         pub fn sar8(a: i8, n: i64) -> i64 { (a >> n) as i64 }\n\
         pub fn lshr8(a: i8, n: i64) -> i64 { (a >>> n) as i64 }\n\
         pub wrapping fn shl16(a: u16, b: u16) -> i64 { (a << b) as i64 }\n\
         pub fn shr64(a: u64, n: i64) -> i64 { (a >> n) as i64 }\n\
         pub fn shri(a: u32, n: i64) -> i64 { (a >> 28) as i64 }\n\
         pub fn sari(a: i32, n: i64) -> i64 { (a >> 28) as i64 }\n\
         pub fn lshri(a: i32, n: i64) -> i64 { (a >>> 28) as i64 }",
        &[
            ("shr8(200, 3)", 25),
            ("sar8(128, 3)", -16),
            ("lshr8(128, 3)", 16),
            ("shl16(32769, 1)", 2),
            ("shr64(-1, 60)", 15),
            ("shri(-1, 0)", 15),
            ("sari(-1, 0)", -1),
            ("lshri(-1, 0)", 15),
        ],
        &["lsr x0, x0, x1", "asr x0, x0, x1"],
    );
}

#[test]
fn views_of_every_width_load_with_their_extension() {
    check(
        "views",
        "pub fn vu64(x: i64, y: i64) -> i64 { let a: u64[2]\n a[0] = x as u64\n a[1] = 3\n if a[0] > a[1] { 1 } else { 0 } }\n\
         pub fn vlist(x: i64, y: i64) -> i64 { let a: u64[3] = {1, 2, 3}\n (a[0] + a[1] + a[2]) as i64 }\n\
         pub fn vi32(x: i64, y: i64) -> i64 { let w: i32[2]\n w[0] = x as i32\n w[0] as i64 }\n\
         pub fn vu16(x: i64, y: i64) -> i64 { let h: u16[2]\n h[1] = x as u16\n h[1] as i64 }\n\
         pub wrapping fn vu8(x: i64, y: i64) -> i64 { let b: u8[2]\n b[0] = 200\n b[1] = 100\n (b[0] + b[1]) as i64 }",
        &[("vu64(-1, 0)", 1), ("vlist(0, 0)", 6), ("vi32(4294967295LL, 0)", -1), ("vu16(-1, 0)", 65535), ("vu8(0, 0)", 44)],
        &["ldrsw x0, [x0]", "ldrh w0, [x0]"],
    );
}

#[test]
fn narrow_globals_results_and_calls_keep_their_kind() {
    check(
        "kinds",
        "let G: u8 = 200\n\
         wrapping fn h8(a: u8) -> u8 { a + a }\n\
         pub wrapping fn g8(x: i64, y: i64) -> i64 { (G + G) as i64 }\n\
         pub wrapping fn callnarrow(x: i64, y: i64) -> i64 { (h8(x as u8) + h8(y as u8)) as i64 }",
        &[("g8(0, 0)", 144), ("callnarrow(100, 300)", 32)],
        &[],
    );
}

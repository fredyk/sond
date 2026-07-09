// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The same library of narrow and unsigned integers (`u8 i8 u16 i16 u32 i32 u64`) built for
//! x86-64 and for AArch64 and RUN on both gives the same answers: wraparound at each width, sign
//! and zero extension of parameters, locals, view elements and results, unsigned compare,
//! divide, remainder and shift, casts between widths, mixed-kind operands, narrow globals,
//! struct fields and slice elements.
//!
//! Needs `aarch64-linux-gnu-gcc` and `qemu-aarch64-static`, so it is run on request:
//! `cargo test --test aarch64_int_parity -- --ignored`.
use std::path::Path;
use std::process::Command;

/// Each kind and the C type a function returning it is declared with.
const KINDS: [(&str, &str); 7] = [
    ("u8", "unsigned char"),
    ("i8", "signed char"),
    ("u16", "unsigned short"),
    ("i16", "short"),
    ("u32", "unsigned int"),
    ("i32", "int"),
    ("u64", "unsigned long long"),
];

/// Per kind: the functions taking two operands of it (or two `i64`) and answering an `i64`.
const PER_KIND: [&str; 14] = [
    "add", "sub", "mul", "bit", "shl", "shr", "lshr", "shk", "cmp", "div", "loc", "view", "list", "call",
];

/// The functions over other shapes, all `(i64-or-narrow, i64-or-narrow) -> i64`.
const OTHERS: [&str; 9] = ["mixcmp", "mixdiv", "mixadd", "mix64", "mixu64", "cast", "glob", "st", "slc"];

fn per_kind(t: &str) -> String {
    format!(
        "pub wrapping fn add_{t}(x: {t}, y: {t}) -> i64 {{ (x + y) as i64 }}\n\
         pub wrapping fn sub_{t}(x: {t}, y: {t}) -> i64 {{ (x - y) as i64 }}\n\
         pub wrapping fn mul_{t}(x: {t}, y: {t}) -> i64 {{ (x * y) as i64 }}\n\
         pub wrapping fn bit_{t}(x: {t}, y: {t}) -> i64 {{ ((x & y) as i64) * 3 + ((x | y) as i64) * 5 + ((x ^ y) as i64) * 7 }}\n\
         pub wrapping fn shl_{t}(x: {t}, y: {t}) -> i64 {{ (x << y) as i64 }}\n\
         pub wrapping fn shr_{t}(x: {t}, y: {t}) -> i64 {{ (x >> y) as i64 }}\n\
         pub wrapping fn lshr_{t}(x: {t}, y: {t}) -> i64 {{ (x >>> y) as i64 }}\n\
         pub wrapping fn shk_{t}(x: {t}, y: {t}) -> i64 {{ ((x << 3) as i64) + ((x >> 5) as i64) * 3 + ((x >>> 7) as i64) * 5 + ((y >>> 1) as i64) * 7 }}\n\
         pub wrapping fn cmp_{t}(x: {t}, y: {t}) -> i64 {{ let mut k = 0\n if x < y {{ k = k + 1 }}\n if x <= y {{ k = k + 2 }}\n \
           if x > y {{ k = k + 4 }}\n if x >= y {{ k = k + 8 }}\n if x == y {{ k = k + 16 }}\n if x != y {{ k = k + 32 }}\n \
           if x < 100 {{ k = k + 64 }}\n k }}\n\
         pub wrapping fn div_{t}(x: {t}, y: {t}) -> i64 {{ if y == 0 {{ return 7777 }}\n ((x / y) as i64) * 1000 + (x % y) as i64 }}\n\
         pub wrapping fn loc_{t}(x: i64, y: i64) -> i64 {{ let a: {t} = (x as {t}) + (y as {t})\n let b = a * a\n \
           let c: {t} = b - (x as {t})\n ((a as i64) * 3 + (b as i64) * 5) + (c as i64) * 7 }}\n\
         pub wrapping fn view_{t}(x: i64, y: i64) -> i64 {{ let v: {t}[4]\n v[0] = x as {t}\n v[1] = y as {t}\n \
           v[2] = v[0] + v[1]\n v[3] = v[0] * v[1]\n let mut k = 0\n if v[0] < v[1] {{ k = 1 }}\n \
           (v[2] as i64) * 3 + (v[3] as i64) * 5 + k + ((v[0] >> 1) as i64) * 7 }}\n\
         pub wrapping fn list_{t}(x: i64, y: i64) -> i64 {{ let v: {t}[3] = {{x as {t}, y as {t}, (x - y) as {t}}}\n \
           (v[0] as i64) + (v[1] as i64) * 3 + (v[2] as i64) * 5 }}\n\
         wrapping fn twice_{t}(x: {t}) -> {t} {{ x + x }}\n\
         pub wrapping fn call_{t}(x: i64, y: i64) -> i64 {{ (twice_{t}(x as {t}) + twice_{t}(y as {t})) as i64 }}\n\
         pub wrapping fn ret_{t}(x: {t}, y: {t}) -> {t} {{ x * y + x }}\n"
    )
}

fn lib() -> String {
    let mut s = String::from(
        "unsafe\n\
         let G8: u8 = 200\n\
         let GI: i16 = -3\n\
         let G32: u32 = 4000000000\n\
         struct P { a: u8, b: i64 }\n",
    );
    for (t, _) in KINDS {
        s.push_str(&per_kind(t));
    }
    s.push_str(
        "pub wrapping fn mixcmp(x: i32, y: u32) -> i64 { let mut k = 0\n if x < y { k = k + 1 }\n if x > y { k = k + 2 }\n k }\n\
         pub wrapping fn mixdiv(x: i32, y: u32) -> i64 { if y == 0 { return 7777 }\n ((x / y) as i64) * 1000 + (x % y) as i64 }\n\
         pub wrapping fn mixadd(x: i8, y: u16) -> i64 { ((x + y) as i64) + ((x * y) as i64) * 3 + ((x >> 2) as i64) * 5 }\n\
         pub wrapping fn mix64(x: u32, y: i64) -> i64 { ((x + y) as i64) + ((x - y) >> 3) as i64 }\n\
         pub wrapping fn mixu64(x: i16, y: u64) -> i64 { let mut k = 0\n if x < y { k = 1 }\n (((x + y) / 3) as i64) * 2 + k }\n\
         pub wrapping fn cast(x: i64, y: i64) -> i64 { ((x as i8) as i64) + (((y as u16) as i8) as i64) * 1000 +\n\
           (((x as i32) as u16) as i64) * 7 + ((((y as i16) as u64) >> 1) as i64) + (((x as u8) as u32) as i64) * 11 }\n\
         pub wrapping fn glob(x: i64, y: i64) -> i64 { ((G8 + G8) as i64) + ((GI * GI) as i64) * 3 +\n\
           (((x as u8) + G8) as i64) * 5 + ((G32 + (y as u32)) as i64) * 7 }\n\
         pub wrapping fn st(x: i64, y: i64) -> i64 { let p = P { a: x as u8, b: y }\n (p.a + 1) as i64 + p.b * 3 }\n\
         wrapping fn ssum(s: i16[]) -> i64 { let mut i = 0\n let mut acc = 0\n for i < s.len { acc = acc + s[i]\n i = i + 1 }\n acc }\n\
         pub wrapping fn slc(x: i64, y: i64) -> i64 { let b: i16[4]\n b[0] = x as i16\n b[1] = y as i16\n \
           b[2] = (x + y) as i16\n b[3] = (x * y) as i16\n let v: i16[] = b[0:4]\n ssum(v) }\n",
    );
    s
}

fn host() -> String {
    let mut names: Vec<String> = Vec::new();
    for (t, _) in KINDS {
        for f in PER_KIND {
            names.push(format!("{f}_{t}"));
        }
    }
    names.extend(OTHERS.iter().map(|s| s.to_string()));
    let mut c = String::from("#include <stdio.h>\ntypedef long long i64;\n");
    for n in &names {
        c.push_str(&format!("i64 {n}(i64, i64);\n"));
    }
    for (t, ct) in KINDS {
        c.push_str(&format!("{ct} ret_{t}(i64, i64);\n"));
    }
    c.push_str("struct F { const char *n; i64 (*f)(i64, i64); };\nstatic struct F fs[] = {\n");
    for n in &names {
        c.push_str(&format!("  {{\"{n}\", {n}}},\n"));
    }
    c.push_str("};\nint main(void) {\n");
    c.push_str(
        "  i64 v[] = {0, 1, -1, 2, 3, 5, 7, 31, 63, 64, 100, 127, 128, 255, 256, -128, -129, 32767, 32768,\n\
         65535, 65536, -32769, 2147483647LL, 2147483648LL, 4294967295LL, 4294967296LL, -2147483649LL,\n\
         0x7fffffffffffffffLL, -0x7fffffffffffffffLL - 1, 1234567890123LL, -987654321LL};\n\
         int nv = sizeof v / sizeof v[0], lines = 0;\n\
         for (unsigned k = 0; k < sizeof fs / sizeof fs[0]; k++)\n\
         for (int i = 0; i < nv; i++) for (int j = 0; j < nv; j++) {\n\
           printf(\"%s(%lld,%lld)=%lld\\n\", fs[k].n, v[i], v[j], fs[k].f(v[i], v[j])); lines++; }\n\
         for (int i = 0; i < nv; i++) for (int j = 0; j < nv; j++) {\n",
    );
    for (t, _) in KINDS {
        c.push_str(&format!(
            "    printf(\"ret_{t}(%lld,%lld)=%lld\\n\", v[i], v[j], (i64)ret_{t}(v[i], v[j])); lines++;\n"
        ));
    }
    c.push_str("  }\n  printf(\"lines %d\\n\", lines);\n  return 0;\n}\n");
    c
}

fn ok(c: &mut Command) -> String {
    let r = c.output().unwrap_or_else(|e| panic!("{c:?}: {e}"));
    assert!(r.status.success(), "{c:?}: {}", String::from_utf8_lossy(&r.stderr));
    String::from_utf8(r.stdout).unwrap()
}

#[test]
#[ignore = "needs an AArch64 cc and qemu-user"]
fn the_same_integer_library_gives_the_same_answers_on_both_architectures() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("a64-iparity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.snd"), lib()).unwrap();
    std::fs::write(dir.join("host.c"), host()).unwrap();
    let sondc = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_sondc"));
        c.current_dir(&dir).env("SONDC_AARCH64_CC", "aarch64-linux-gnu-gcc");
        c
    };
    ok(sondc().args(["lib.snd", "--object", "-o", "x86.o"]));
    ok(sondc().args(["lib.snd", "--object", "--target", "aarch64", "-o", "arm.o"]));
    ok(Command::new("cc").current_dir(&dir).args(["host.c", "x86.o", "-o", "x86"]));
    ok(Command::new("aarch64-linux-gnu-gcc").current_dir(&dir).args(["-static", "host.c", "arm.o", "-o", "arm"]));
    let x86 = ok(&mut Command::new(dir.join("x86")));
    let per_pair = 7 * PER_KIND.len() + OTHERS.len() + 7;
    assert!(x86.ends_with(&format!("lines {}\n", 31 * 31 * per_pair)), "the corpus must actually run");
    let arm = ok(Command::new("qemu-aarch64-static").current_dir(&dir).arg("./arm"));
    if arm != x86 {
        let diff: Vec<String> = x86
            .lines()
            .zip(arm.lines())
            .filter(|(a, b)| a != b)
            .take(40)
            .map(|(a, b)| format!("x86-64 {a}\naarch64 {b}"))
            .collect();
        panic!("{} lines differ, the first:\n{}", x86.lines().zip(arm.lines()).filter(|(a, b)| a != b).count(), diff.join("\n"));
    }
}

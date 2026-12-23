// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The same `f64` library built for x86-64 and for AArch64 and RUN on both gives the same answers:
//! arithmetic, comparisons, conversions, float arguments and results, a float in a loop and `*p`
//! on `*f64` / `*f32`, and more float and integer arguments than there are registers. The float
//! remainder, which x86-64 does not compile, is held to C's `fmod` on AArch64.
//!
//! Needs `aarch64-linux-gnu-gcc` and `qemu-aarch64-static`, so it is run on request:
//! `cargo test --test aarch64_float_parity -- --ignored`.
use std::path::Path;
use std::process::Command;

const LIB: &str = "unsafe\n\
let SCALE: f64 = 0.125\n\
fn mix(a: f64, n: i64, b: f64) -> f64 { a * (n as f64) + b }\n\
pub fn g0(x: f64, y: f64) -> f64 { (x + y) * (x - y) / (y * y + 0.5) }\n\
pub fn g1(x: f64, y: f64) -> i64 { if x < y { return 1 }\n if x == y { return 2 }\n if x >= y { 3 } else { 4 } }\n\
pub fn g2(x: f64, y: f64) -> f64 { mix(y, 3, x) - x * SCALE }\n\
pub fn g3(x: f64, y: f64) -> i64 { (x * 1000.0) as i64 + (y as i64) * 7 }\n\
pub fn g4(x: f64, y: f64) -> f64 { let mut s = 0.0\n let mut i = 0\n for i < 10 { s = s + x * (i as f64)\n i = i + 1 }\n s - y }\n\
pub fn g5(x: f64, y: f64) -> f64 { let a: f64[2]\n let p: *f64 = unsafe { ptr_of(a) }\n unsafe { *p = x }\n let w: f32[2]\n let q: *f32 = unsafe { ptr_of(w) }\n unsafe { *q = y }\n unsafe { *p * 2.0 + *q } }\n\
pub fn g6(x: f64, y: f64) -> f64 { let z = -(x - y)\n if z > 0.0 { z } else { y * 0.5 } }\n\
pub fn many(a0: f64, a1: f64, a2: f64, a3: f64, a4: f64, a5: f64, a6: f64, a7: f64, a8: f64, a9: f64) -> f64 {\n\
 a0 - a1 * 2.0 + a2 * 3.0 - a3 * 4.0 + a4 * 5.0 - a5 * 6.0 + a6 * 7.0 - a7 * 8.0 + a8 * 9.0 - a9 * 10.0 }\n\
pub fn mixed(i0: i64, f0: f64, i1: i64, f1: f64, i2: i64, f2: f64, i3: i64, f3: f64, i4: i64, f4: f64,\n\
 i5: i64, f5: f64, i6: i64, f6: f64, i7: i64, f7: f64, i8: i64, f8: f64, i9: i64, f9: f64) -> f64 {\n\
 ((i0 + 2 * i1 + 3 * i2 + 4 * i3 + 5 * i4 + 6 * i5 + 7 * i6 + 8 * i7 + 9 * i8 + 10 * i9) as f64) * 0.5 +\n\
 f0 - f1 * 2.0 + f2 * 3.0 - f3 * 4.0 + f4 * 5.0 - f5 * 6.0 + f6 * 7.0 - f7 * 8.0 + f8 * 9.0 - f9 * 10.0 }\n";

const HOST: &str = r#"
#include <stdio.h>
typedef double (*fd)(double, double);
typedef long long (*fi)(double, double);
double g0(double,double),g2(double,double),g4(double,double),g5(double,double),g6(double,double);
long long g1(double,double),g3(double,double);
double many(double,double,double,double,double,double,double,double,double,double);
double mixed(long long,double,long long,double,long long,double,long long,double,long long,double,
             long long,double,long long,double,long long,double,long long,double,long long,double);
int main(void) {
  fd d[] = {g0,g2,g4,g5,g6};
  fi i[] = {g1,g3};
  double n[] = {0.0,1.0,-1.0,0.5,-2.25,3.75,1e6,-1e-3,123.456,7.0};
  for (int a=0;a<10;a++) for (int b=0;b<10;b++) {
    for (int k=0;k<5;k++) printf("d%d(%g,%g)=%.17g\n", k, n[a], n[b], d[k](n[a], n[b]));
    for (int k=0;k<2;k++) printf("i%d(%g,%g)=%lld\n", k, n[a], n[b], i[k](n[a], n[b]));
  }
  for (int a=0;a<10;a++) {
#define N(k) n[(a+k)%10]
    printf("many%d=%.17g\n", a, many(N(0),N(1),N(2),N(3),N(4),N(5),N(6),N(7),N(8),N(9)));
    printf("mixed%d=%.17g\n", a, mixed(a,N(0),a+1,N(1),a-2,N(2),3*a,N(3),a+4,N(4),
                                        -a,N(5),a+6,N(6),7,N(7),a*a,N(8),9-a,N(9)));
  }
}
"#;

fn ok(c: &mut Command) -> String {
    let r = c.output().unwrap_or_else(|e| panic!("{c:?}: {e}"));
    assert!(r.status.success(), "{c:?}: {}", String::from_utf8_lossy(&r.stderr));
    String::from_utf8(r.stdout).unwrap()
}

#[test]
#[ignore = "needs an AArch64 cc and qemu-user"]
fn the_same_float_library_gives_the_same_answers_on_both_architectures() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("a64-fparity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.snd"), LIB).unwrap();
    std::fs::write(dir.join("host.c"), HOST).unwrap();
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
    assert_eq!(x86.lines().count(), 720, "the corpus must actually run");
    let arm = ok(Command::new("qemu-aarch64-static").current_dir(&dir).arg("./arm"));
    assert_eq!(arm, x86);
}

const REM_LIB: &str = "pub fn rem(x: f64, y: f64) -> f64 { x % y }\n\
pub fn remf(x: f32, y: f32) -> f32 { x % y }\n";

/// Prints only the pairs where `%` and `fmod` disagree (two NaNs agree), then how many it checked.
const REM_HOST: &str = r#"
#include <stdio.h>
#include <string.h>
#include <math.h>
#include <float.h>
double rem(double,double);
float remf(float,float);
static int same(double a, double b) {
  if (isnan(a) && isnan(b)) return 1;
  unsigned long long x, y; memcpy(&x, &a, 8); memcpy(&y, &b, 8); return x == y;
}
int main(void) {
  double n[] = {0.0,-0.0,1.0,-1.0,0.5,5.3,0.1,3.0,-7.5,1e17,1e300,-1e-300,4.9e-324,2.2250738585072014e-308,
                1.5e-310,123.456,1e-5,DBL_MAX,INFINITY,-INFINITY,NAN,6.02214076e23,-2.5,0.3};
  int c = sizeof n / sizeof n[0], checked = 0;
  for (int a=0;a<c;a++) for (int b=0;b<c;b++) {
    double r = rem(n[a], n[b]), w = fmod(n[a], n[b]);
    if (!same(r, w)) printf("rem(%a,%a)=%a want %a\n", n[a], n[b], r, w);
    float x = (float)n[a], y = (float)n[b];
    float rf = remf(x, y), wf = fmodf(x, y);
    if (!same(rf, wf)) printf("remf(%a,%a)=%a want %a\n", x, y, rf, wf);
    checked += 2;
  }
  printf("checked %d\n", checked);
}
"#;

#[test]
#[ignore = "needs an AArch64 cc and qemu-user"]
fn the_float_remainder_is_c_fmod_on_aarch64() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("a64-frem-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.snd"), REM_LIB).unwrap();
    std::fs::write(dir.join("host.c"), REM_HOST).unwrap();
    let mut sondc = Command::new(env!("CARGO_BIN_EXE_sondc"));
    sondc.current_dir(&dir).env("SONDC_AARCH64_CC", "aarch64-linux-gnu-gcc");
    ok(sondc.args(["lib.snd", "--object", "--target", "aarch64", "-o", "arm.o"]));
    ok(Command::new("aarch64-linux-gnu-gcc").current_dir(&dir).args(["-static", "host.c", "arm.o", "-lm", "-o", "arm"]));
    let arm = ok(Command::new("qemu-aarch64-static").current_dir(&dir).arg("./arm"));
    assert_eq!(arm, "checked 1152\n");
}

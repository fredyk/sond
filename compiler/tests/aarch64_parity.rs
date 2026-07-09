// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The same library built for x86-64 and for AArch64 and RUN on both gives the same answers.
//!
//! Needs `aarch64-linux-gnu-gcc` and `qemu-aarch64-static`, so it is run on request:
//! `cargo test --test aarch64_parity -- --ignored`.
use std::path::Path;
use std::process::Command;

fn lib() -> String {
    let lets: String = (0..700).map(|i| format!("    let v{i} = x * {} + y\n", i + 1)).collect();
    format!(
        "let K: i64 = -81985529216486896\n\
wrapping fn add(x: i64, y: i64) -> i64 {{ x + y }}\n\
pub wrapping fn f0(x: i64, y: i64) -> i64 {{ x + y * 3 - (x - y) }}\n\
pub wrapping fn f1(x: i64, y: i64) -> i64 {{ ((x & y) | (x ^ 255)) + K }}\n\
pub wrapping fn f2(x: i64, y: i64) -> i64 {{ (x << 7) + (y >> 3) - (x >>> 60) }}\n\
pub fn f3(x: i64, y: i64) -> i64 {{ if x < y && x != 0 || y == 7 {{ return 1 }}\n if x >= y {{ 2 }} else {{ 3 }} }}\n\
pub wrapping fn f4(x: i64, y: i64) -> i64 {{ let a = if x > y {{ let d = x - y\n d * 2 }} else {{ 5 }}\n a - y }}\n\
pub wrapping fn f5(x: i64, y: i64) -> i64 {{\n{lets}    v0 + v31 + v32 + v33 + v511 + v512 + v699 }}\n\
pub wrapping fn f6(x: i64, y: i64) -> i64 requires {{ y != 0\n x >= -9223372036854775807 }} {{ x / y }}\n\
pub wrapping fn f7(x: i64, y: i64) -> i64 requires {{ y != 0\n x >= -9223372036854775807 }} {{ x % y }}\n"
    )
}

const HOST: &str = r#"
#include <stdio.h>
#include <stdlib.h>
typedef long long i64;
i64 f0(i64,i64),f1(i64,i64),f2(i64,i64),f3(i64,i64),f4(i64,i64),f5(i64,i64),f6(i64,i64),f7(i64,i64);
int main(int c, char **v) {
  i64 (*f[])(i64,i64) = {f0,f1,f2,f3,f4,f5,f6,f7};
  if (c == 4) { f[atoi(v[1])](strtoll(v[2],0,10), strtoll(v[3],0,10)); return 0; }
  i64 n[] = {0,1,-1,2,3,7,-7,255,4096,86400,-86401,1234567890123LL,0x7fffffffffffffffLL,-0x7fffffffffffffffLL-1};
  for (int k=0;k<8;k++) for (int i=0;i<14;i++) for (int j=0;j<14;j++) {
    if (k>=6 && (n[j]==0 || i==13)) continue;
    printf("f%d(%lld,%lld)=%lld\n", k, n[i], n[j], f[k](n[i], n[j]));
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
fn the_same_library_gives_the_same_answers_on_both_architectures() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("a64-parity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.snd"), lib()).unwrap();
    std::fs::write(dir.join("host.c"), HOST).unwrap();
    let sondc = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_sondc"));
        c.current_dir(&dir).env("SONDC_AARCH64_CC", "aarch64-linux-gnu-gcc");
        c
    };
    ok(sondc().args(["lib.snd", "--object", "-o", "x86.o"]));
    ok(sondc().args(["lib.snd", "--object", "--target", "aarch64", "-o", "arm.o"]));
    ok(sondc().args(["lib.snd", "--shared", "--target", "aarch64", "-o", "libarm.so"]));
    ok(Command::new("cc").current_dir(&dir).args(["host.c", "x86.o", "-o", "x86"]));
    let arm_cc = || {
        let mut c = Command::new("aarch64-linux-gnu-gcc");
        c.current_dir(&dir);
        c
    };
    ok(arm_cc().args(["-static", "host.c", "arm.o", "-o", "arm"]));
    ok(arm_cc().args(["host.c", "./libarm.so", "-o", "arm-so"]));

    let x86 = ok(&mut Command::new(dir.join("x86")));
    let qemu = || {
        let mut c = Command::new("qemu-aarch64-static");
        c.current_dir(&dir).args(["-L", "/usr/aarch64-linux-gnu"]);
        c
    };
    assert!(x86.lines().count() > 1500, "the corpus must actually run");
    assert_eq!(ok(qemu().arg("./arm")), x86);
    assert_eq!(ok(qemu().arg("./arm-so")), x86);

    for args in [["6", "5", "0"], ["7", "5", "0"], ["6", "-9223372036854775808", "-1"], ["7", "-9223372036854775808", "-1"]] {
        assert!(!Command::new(dir.join("x86")).args(args).status().unwrap().success(), "{args:?} on x86-64");
        assert!(!qemu().arg("./arm").args(args).status().unwrap().success(), "{args:?} on aarch64");
    }
}

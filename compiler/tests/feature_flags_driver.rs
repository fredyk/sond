// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Conditional compilation by feature flags: the `sondc` driver, end to end.
//!
//! This is the physical proof that gating happens BEFORE codegen, not as a strip afterwards. A
//! feature-gated function carries a string literal found nowhere else. Compiled WITH its feature,
//! both the function's symbol and the literal are in the native binary; compiled WITHOUT it, `nm`
//! and `strings` find neither: the symbol was never emitted and the literal never interned.

use sondc::scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;

const SONDC: &str = env!("CARGO_BIN_EXE_sondc");
const SYMBOL: &str = "premium_only_fn";
const MARKER: &str = "PREMIUM_UNIQUE_MARKER_9f3a2c7e";

fn write_demo(dir: &Path) -> PathBuf {
    let p = dir.join("feature_demo.snd");
    std::fs::write(
        &p,
        "feature premium;\n\
         \n\
         #[feature(premium)]\n\
         pub fn premium_only_fn() -> i64 {\n\
         \x20   print(\"PREMIUM_UNIQUE_MARKER_9f3a2c7e\")\n\
         \x20   1\n\
         }\n\
         \n\
         fn main() -> i64 {\n\
         \x20   0\n\
         }\n",
    )
    .unwrap();
    p
}

fn compile(src: &Path, out: &Path, features: &[&str]) {
    let mut c = Command::new(SONDC);
    c.arg(src).arg("-o").arg(out);
    for f in features {
        c.arg(format!("--feature={f}"));
    }
    let o = c.output().expect("sondc runs");
    assert!(
        o.status.success(),
        "sondc must compile with features {features:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn reads(tool: &str, bin: &Path) -> String {
    let o = Command::new(tool)
        .arg(bin)
        .output()
        .unwrap_or_else(|e| panic!("`{tool}` runs: {e}"));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn a_gated_symbol_and_its_literal_live_in_the_binary_only_with_the_feature() {
    let dir = Scratch::new("sond_ff_driver");
    std::fs::create_dir_all(&dir).unwrap();
    let src = write_demo(&dir);

    let on = dir.join("on");
    compile(&src, &on, &["premium"]);
    assert!(
        reads("nm", &on).contains(SYMBOL),
        "with --feature=premium the gated symbol is in the binary"
    );
    assert!(
        reads("strings", &on).contains(MARKER),
        "with --feature=premium the gated literal is in the binary"
    );

    let off = dir.join("off");
    compile(&src, &off, &[]);
    assert!(
        !reads("nm", &off).contains(SYMBOL),
        "without the feature the gated symbol never reaches the binary"
    );
    assert!(
        !reads("strings", &off).contains(MARKER),
        "without the feature the gated literal never reaches the binary"
    );
}

#[test]
fn an_undeclared_active_feature_fails_the_compile_naming_it() {
    let dir = Scratch::new("sond_ff_driver_bad");
    std::fs::create_dir_all(&dir).unwrap();
    let src = write_demo(&dir);
    let out = dir.join("x");
    let o = Command::new(SONDC)
        .arg(&src)
        .arg("-o")
        .arg(&out)
        .arg("--feature=nope")
        .output()
        .expect("sondc runs");
    assert!(
        !o.status.success(),
        "`--feature=nope` names a feature nothing declares and must fail the compile"
    );
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("nope"),
        "the error names the undeclared feature: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

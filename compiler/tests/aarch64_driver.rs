// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `--target aarch64`: the driver never hands back code for another architecture.
use std::path::PathBuf;
use std::process::{Command, Output};

const SRC: &str = "pub fn answer() -> i64 { 42 }\n";

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("a64-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.snd"), SRC).unwrap();
    dir
}

fn sondc(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sondc"))
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .env_remove("SONDC_AARCH64_CC")
        .output()
        .unwrap()
}

fn emits_arm(dir: &PathBuf, args: &[&str]) {
    let r = sondc(dir, args);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let asm = std::fs::read_to_string(dir.join("out.s")).expect("the assembly must be there");
    assert!(asm.contains("stp x29, x30"), "{asm}");
}

#[test]
fn a_cached_x86_library_is_never_served_for_aarch64() {
    let dir = scratch("cache");
    assert!(sondc(&dir, &["lib.snd", "--shared", "-o", "out"]).status.success());
    assert!(sondc(&dir, &["lib.snd", "--shared", "-o", "out"]).status.success());
    emits_arm(&dir, &["lib.snd", "--shared", "--target", "aarch64", "-o", "out"]);
}

#[test]
fn the_value_of_target_is_not_taken_for_the_input_file() {
    emits_arm(&scratch("order"), &["--target", "aarch64", "--shared", "lib.snd", "-o", "out"]);
}

#[test]
fn an_unknown_target_is_refused() {
    let dir = scratch("unknown");
    for args in [
        &["lib.snd", "--shared", "--target", "arm64", "-o", "out"][..],
        &["lib.snd", "--shared", "-o", "out", "--target"][..],
    ] {
        let r = sondc(&dir, args);
        assert!(!r.status.success());
        assert!(String::from_utf8_lossy(&r.stderr).contains("--target"));
    }
}

#[test]
fn a_form_the_backend_does_not_have_is_refused() {
    let dir = scratch("form");
    for extra in [
        &[][..],
        &["--freestanding"],
        &["--windows", "--shared"],
        &["--shared", "--obfuscate"],
        &["--shared", "--pic16"],
    ] {
        let mut args = vec!["lib.snd", "--target", "aarch64", "-o", "out"];
        args.extend(extra);
        let r = sondc(&dir, &args);
        assert!(!r.status.success(), "{extra:?} must be refused");
        assert!(String::from_utf8_lossy(&r.stderr).contains("aarch64"), "{extra:?}");
    }
}

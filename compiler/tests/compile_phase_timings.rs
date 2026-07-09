// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `SONDC_TIMINGS=1` makes the driver report how long each pass took, on stderr, one line per
//! pass, so a slow pass can be found on a real program without a profiler.

use std::process::Command;

#[test]
fn sondc_timings_names_every_pass_on_stderr() {
    let dir = sondc::scratch::Scratch::new("sondc-phase-timings");
    let src = dir.path().join("prog.snd");
    std::fs::write(&src, "fn main() -> i64 {\n    return 7\n}\n").unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&src)
        .arg("-o")
        .arg(dir.path().join("prog.bin"))
        .env("HOME", &home)
        .env("SONDC_TIMINGS", "1")
        .output()
        .expect("sondc must be runnable");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let err = String::from_utf8_lossy(&out.stderr);
    for pass in ["resolve", "parse", "lower", "verify", "codegen"] {
        assert!(
            err.lines().any(|l| l.starts_with("sondc-timing: ") && l.contains(pass)),
            "no timing line for `{pass}` in:\n{err}"
        );
    }
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `sondc --version` and `sond --version` print the crate version on one line, so a release can
//! check that the binaries it ships report the version its tag names.

use std::process::Command;

fn version_line(bin: &str) -> String {
    let out = Command::new(bin)
        .arg("--version")
        .output()
        .expect("the binary runs");
    assert!(
        out.status.success(),
        "{bin} --version exited with {:?}: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("the version line is UTF-8")
}

#[test]
fn sondc_prints_the_crate_version() {
    assert_eq!(
        version_line(env!("CARGO_BIN_EXE_sondc")),
        format!("sondc {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn sond_prints_the_crate_version() {
    assert_eq!(
        version_line(env!("CARGO_BIN_EXE_sond")),
        format!("sond {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn sondc_version_flag_is_not_read_as_an_input_file() {
    // `--version` anywhere but alone is not special: a missing source is still an error.
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .args(["--version", "does-not-exist.snd"])
        .output()
        .expect("sondc runs");
    assert!(!out.status.success());
}

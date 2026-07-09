// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
use std::path::PathBuf;
use std::process::Command;

fn explain(topic: &str, src: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("explain-case");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(format!("{topic}.snd"));
    std::fs::write(&f, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sondc")).arg(&f).arg(format!("--explain={topic}")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn explain_decimal_lists_each_narrowing_with_its_mode_and_handler() {
    let said = explain(
        "decimal",
        "fn f(a: decimal<9,3>) -> i64 {\n    let b: decimal<6,2> = narrow(a, RoundHalfUp) else size_error { return 9 }\n    0\n}\nfn main() -> i64 { 0 }\n",
    );
    assert!(said.contains("f:") && said.contains("narrow rounding=RoundHalfUp") && said.contains("handler=present"), "{said}");
}

#[test]
fn explain_frontier_lists_unsafe_functions_and_externs() {
    let said = explain(
        "frontier",
        "unsafe\nfn raw() -> i64 { 0 }\nfn main() -> i64 { raw() }\n",
    );
    assert!(said.contains("unsafe fn raw"), "{said}");
}

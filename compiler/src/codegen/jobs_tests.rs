// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The hosted code generator emits its functions in parallel. Its output must not depend on how
//! many workers emitted them: `-j1` and `-jN` are byte-identical.

use super::*;
use crate::codegen::testutil::parse_and_lower;

/// A program of `n` functions, each with a string literal and a local, and a `main` that calls
/// the first of them.
fn program(n: usize) -> String {
    let mut src = String::new();
    for i in 0..n {
        src.push_str(&format!(
            "fn f{i}(x: i64) -> i64 {{\n    let s: string = \"text {i}\"\n    let t = x + {i}\n    t\n}}\n"
        ));
    }
    src.push_str("fn main() -> i64 {\n    let mut t = 0\n    t = f0(t)\n    t\n}\n");
    src
}

#[test]
fn hosted_output_does_not_depend_on_the_worker_count() {
    let (funcs, globals, structs) = parse_and_lower(&program(60), "host");
    let obf = ObfOptions::default();
    let serial = emit_program_jobs_g(&globals, &structs, &funcs, &obf, 1);
    let parallel = emit_program_jobs_g(&globals, &structs, &funcs, &obf, 4);
    assert!(serial == parallel, "the output differs: {}", first_difference(&serial, &parallel));
}

/// Where two outputs first part ways, for a failure message.
fn first_difference(a: &str, b: &str) -> String {
    for (i, (x, y)) in a.lines().zip(b.lines()).enumerate() {
        if x != y {
            return format!("line {}: `{x}` against `{y}`", i + 1);
        }
    }
    format!("{} lines against {} lines", a.lines().count(), b.lines().count())
}

#[test]
fn a_cpu_feature_probe_in_any_function_emits_its_helper_once() {
    // The probe's helper is written after every function, on the strength of a flag the call sets
    // while its function is emitted, in that function's own copy of the state.
    for src in [
        "fn main() -> i64 { if cpu_has_avx2() { return 1 } return 0 }\n",
        "fn probe() -> i64 { if cpu_has_avx2() { return 1 } return 0 }\n\
         fn other() -> i64 { cpu_has_avx2() }\n\
         fn main() -> i64 { probe() + other() }\n",
    ] {
        let (funcs, globals, structs) = parse_and_lower(src, "host");
        let obf = ObfOptions::default();
        for jobs in [1, 4] {
            let asm = emit_program_jobs_g(&globals, &structs, &funcs, &obf, jobs);
            assert!(asm.contains("call sond_cpu_has_avx2"), "the probe is called");
            assert_eq!(
                asm.matches("\nsond_cpu_has_avx2:\n").count(),
                1,
                "at -j {jobs} the probe's helper must be emitted exactly once"
            );
        }
    }
}

#[test]
fn a_function_copy_shares_the_program_tables() {
    // Each function is emitted from a copy of the program state. A table that lists every function
    // must be shared by those copies, not copied once per function, or the copies cost O(n^2).
    let (funcs, _globals, _structs) = parse_and_lower(&program(3), "host");
    let mut cg = Codegen::default();
    cg.set_vector_sigs(&funcs);
    let copy = cg.clone();
    assert!(
        std::sync::Arc::ptr_eq(&copy.vec.sigs, &cg.vec.sigs),
        "the vector signature table is copied per function"
    );
}

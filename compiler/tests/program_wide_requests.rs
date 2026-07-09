// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! A function body can ask for something the program emits only once, after every function: a
//! runtime helper (`cpu_has_avx2`, `print_int`, the arena), a pool of constants (strings, code
//! points, doubles, vectors) or a data cell (the join cells of a `spawn`, the result cells of a
//! `par`). The hosted build emits every function from its own copy of the program state, so each of
//! those requests has to reach the program, or the binary fails to link or reads the wrong data.
//!
//! Every case puts the request in a function other than the one that starts the program, builds
//! the program with the real binary at one and at several job counts, links it, and runs it.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The job counts each program is built with: one worker, and several.
const JOB_COUNTS: [&str; 2] = ["1", "3"];

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("program-wide-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    dir
}

/// Builds `src` with `extra` flags at `jobs` workers, in a home of its own so the build cache
/// cannot answer, and returns the binary. Fails the test, quoting the compiler, if the build or
/// the link fails.
fn build(dir: &Path, src: &str, jobs: &str, extra: &[&str]) -> PathBuf {
    let entry = dir.join("main.snd");
    std::fs::write(&entry, src).expect("the test source must be writable");
    let bin = dir.join(format!("main-j{jobs}.bin"));
    let home = dir.join(format!("home-j{jobs}"));
    std::fs::create_dir_all(&home).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .args(extra)
        .args(["-j", jobs, "-o"])
        .arg(&bin)
        .env("HOME", &home)
        .output()
        .expect("sondc must be runnable");
    assert!(
        out.status.success(),
        "the program must build and link at -j {jobs}, but sondc said:\n{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    bin
}

/// Builds and runs `src` at every job count; returns `(exit code, stdout)` for each.
fn run_all(case: &str, src: &str, extra: &[&str]) -> Vec<(i32, String)> {
    let dir = case_dir(case);
    JOB_COUNTS
        .iter()
        .map(|jobs| {
            let bin = build(&dir, src, jobs, extra);
            let out = Command::new(&bin).output().expect("the compiled program must run");
            let code = out.status.code().expect("the program must exit normally, not by signal");
            (code, String::from_utf8_lossy(&out.stdout).into_owned())
        })
        .collect()
}

/// Every build of `src` exits with `want`.
#[track_caller]
fn exits_with(case: &str, src: &str, want: i32) {
    for (code, out) in run_all(case, src, &[]) {
        assert_eq!(code, want, "`{case}` exit status (stdout: {out:?})");
    }
}

/// Every build of `src` exits 0 and prints `want` (whitespace ignored).
#[track_caller]
fn prints(case: &str, src: &str, want: &str) {
    for (code, out) in run_all(case, src, &[]) {
        assert_eq!(code, 0, "`{case}` exit status (stdout: {out:?})");
        let digits: String = out.split_whitespace().collect();
        assert_eq!(digits, want, "`{case}` output");
    }
}

/// The CPU answers either way; what is checked is that the program links and the answer is a
/// boolean.
#[track_caller]
fn answers_a_boolean(case: &str, src: &str, extra: &[&str]) {
    for (code, out) in run_all(case, src, extra) {
        assert!(code == 0 || code == 1, "`{case}` must exit 0 or 1, got {code} (stdout: {out:?})");
    }
}

// ---- cpu_has_avx2: its helper is emitted once, after every function ----

#[test]
fn cpu_has_avx2_in_the_entry_links_and_answers() {
    answers_a_boolean(
        "avx2-entry",
        "fn main() -> i64 { if cpu_has_avx2() { return 1 } return 0 }\n",
        &[],
    );
}

#[test]
fn cpu_has_avx2_after_an_unsafe_declaration_links_and_answers() {
    answers_a_boolean(
        "avx2-unsafe",
        "unsafe\nfn main() -> i64 { if cpu_has_avx2() { return 1 } return 0 }\n",
        &[],
    );
}

#[test]
fn cpu_has_avx2_in_another_function_links_and_answers() {
    answers_a_boolean(
        "avx2-callee",
        "fn probe() -> i64 { if cpu_has_avx2() { return 1 } return 0 }\n\
         fn main() -> i64 { probe() }\n",
        &[],
    );
}

#[test]
fn cpu_has_avx2_in_a_lambda_links_and_answers() {
    answers_a_boolean(
        "avx2-lambda",
        "fn main() -> i64 {\n    let probe = fn() -> i64 {\n        if cpu_has_avx2() { return 1 }\n        return 0\n    }\n    probe()\n}\n",
        &[],
    );
}

#[test]
fn cpu_has_avx2_in_a_spawn_block_links_and_answers() {
    for (code, out) in run_all(
        "avx2-spawn",
        "fn go() -> i64 {\n    spawn {\n        print_int(cpu_has_avx2())\n    }\n    0\n}\n\
         fn main() -> i64 { go() }\n",
        &[],
    ) {
        assert_eq!(code, 0, "exit status (stdout: {out:?})");
        let said = out.trim();
        assert!(said == "0" || said == "1", "the spawned body must print 0 or 1, got {said:?}");
    }
}

#[test]
fn cpu_has_avx2_under_test_links_and_passes() {
    let src = "include \"x86_64/linux/testing.snd\"\n\
               fn probe() -> i64 { if cpu_has_avx2() { return 1 } return 0 }\n\
               test \"the probe answers a boolean\" {\n    let r = probe()\n    assert(r == 0 || r == 1)\n}\n";
    for (code, out) in run_all("avx2-test", src, &["--test"]) {
        assert_eq!(code, 0, "the test build must pass (stdout: {out:?})");
    }
}

#[test]
fn an_avx2_kernel_behind_cpu_has_avx2_links_and_runs_the_path_the_cpu_has() {
    // The same answer on either path: 20 + 27 from the wide one, 27 + 20 from the narrow one.
    prints(
        "avx2-kernel",
        "#[target_feature(avx2)]\nfn wide(x: i64) -> i64 {\n\
         \x20   let v = u32x8_splat(x) + u32x8(0, 1, 2, 3, 4, 5, 6, 7)\n\
         \x20   vlane(v, 7) + vlane(v, 0)\n}\n\
         fn narrow(x: i64) -> i64 {\n\
         \x20   let a = u32x4_splat(x) + u32x4(0, 1, 2, 3)\n\
         \x20   let b = u32x4_splat(x) + u32x4(4, 5, 6, 7)\n\
         \x20   vlane(b, 3) + vlane(a, 0)\n}\n\
         fn pick(x: i64) -> i64 { if cpu_has_avx2() { wide(x) } else { narrow(x) } }\n\
         fn main() -> i64 {\n    print_int(pick(20))\n    0\n}\n",
        "47",
    );
}

// ---- the other requests a function makes of the whole program ----

#[test]
fn a_string_literal_in_another_function_is_in_the_program() {
    prints(
        "string-pool",
        "fn say() -> i64 {\n    print(\"pool\")\n    0\n}\nfn main() -> i64 { say() }\n",
        "pool",
    );
}

#[test]
fn a_string_value_in_another_function_reads_its_code_points() {
    exits_with(
        "char-pool",
        "fn second() -> i64 {\n    let s: string = \"abc\"\n    s[1]\n}\nfn main() -> i64 { second() - 60 }\n",
        38,
    );
}

#[test]
fn a_double_literal_in_another_function_is_in_the_program() {
    exits_with(
        "float-pool",
        "fn scaled() -> i64 {\n    let x: f64 = 2.5\n    (x * 4.0) as i64\n}\nfn main() -> i64 { scaled() }\n",
        10,
    );
}

#[test]
fn a_vector_constant_in_another_function_is_in_the_program() {
    exits_with(
        "vector-pool",
        "fn third() -> i64 {\n    let v = u32x4(11, 22, 33, 44)\n    vlane(v, 2)\n}\nfn main() -> i64 { third() }\n",
        33,
    );
}

#[test]
fn print_int_in_another_function_links_its_helper() {
    prints(
        "print-int",
        "fn show() -> i64 {\n    print_int(42)\n    0\n}\nfn main() -> i64 { show() }\n",
        "42",
    );
}

#[test]
fn a_signed_print_int_in_another_function_links_its_helper() {
    prints(
        "print-int-signed",
        "fn show() -> i64 {\n    let n: i64 = 0 - 7\n    print_int(n)\n    0\n}\nfn main() -> i64 { show() }\n",
        "-7",
    );
}

#[test]
fn a_reserved_view_in_another_function_links_its_helper() {
    exits_with(
        "view-alloc",
        "fn fill() -> i64 {\n    let n = 16\n    let ar: i32[n]\n    ar[0] = 7\n    ar[15] = 35\n    ar[0] + ar[15] + ar[8]\n}\n\
         fn main() -> i64 { fill() }\n",
        42,
    );
}

#[test]
fn an_arena_in_another_function_links_its_helpers() {
    exits_with(
        "arena",
        "unsafe\nfn use_arena() -> i64 {\n    let mut v = 0\n    arena r {\n        let p = alloc(r, 16)\n        unsafe {\n            *(p as *i64) = 42\n            v = *(p as *i64)\n        }\n    }\n    v\n}\n\
         fn main() -> i64 { use_arena() }\n",
        42,
    );
}

#[test]
fn a_spawn_in_another_function_has_its_join_cells() {
    prints(
        "spawn-cells",
        "fn worker(x: i64) -> i64 {\n    print_int(x)\n    0\n}\n\
         fn go() -> i64 {\n    spawn worker(41 + 1)\n    0\n}\nfn main() -> i64 { go() }\n",
        "42",
    );
}

#[test]
fn a_spawn_in_a_loop_in_another_function_has_its_slot_table() {
    exits_with(
        "spawn-table",
        "unsafe\nfn worker(out: i64, i: i64) -> i64 { atomic_add64(out + i * 8, i + 1)\n0 }\n\
         fn run(out: i64) -> i64 { let mut i = 0\nfor i < 8 { spawn worker(out, i)\ni = i + 1 }\n0 }\n\
         fn total() -> i64 {\n\
           let slots: i64[8]\n\
           let mut k = 0\n\
           for k < 8 { slots[k] = 0\nk = k + 1 }\n\
           run(slots)\n\
           let mut sum = 0\n\
           k = 0\n\
           for k < 8 { sum = sum + slots[k]\nk = k + 1 }\n\
           sum }\n\
         fn main() -> i64 { total() }\n",
        36,
    );
}

#[test]
fn a_par_let_in_another_function_has_its_result_cells() {
    exits_with(
        "par-cells",
        "fn one() -> i64 { 1 }\nfn two() -> i64 { 2 }\nfn three() -> i64 { 3 }\n\
         fn combine() -> i64 {\n    let a ~~ b ~~ c = par one() ~~ two() ~~ three()\n    a * 16 + b * 4 + c\n}\n\
         fn main() -> i64 { combine() }\n",
        27,
    );
}

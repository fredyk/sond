// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0022 part B, phase B2: a transaction runs. Each program here carries `lib/any/db/tx.snd`
//! and a fake driver (`impl Tx for host`) that records every call it gets as one decimal digit of
//! `EV`, so the order of begin, commit, rollback, savepoint and release is the number the program
//! checks:
//!
//!   1 begin   2 commit   3 rollback   4 savepoint   5 release   6 rollback to   7 lock row
//!   8 the body's own work   9 the wait between two attempts
//!
//! The accepted programs are compiled by the real `sondc` and RUN: exit code 0 means every check
//! inside held, any other code names the check that failed. The refused ones must carry their
//! RFC-0022 code (E2220-E2231).

use std::path::{Path, PathBuf};
use std::process::Command;

const LIBRARY: &str = include_str!("../../lib/any/db/tx.snd");

/// The fake driver. `COMMIT_FAILS` commits fail with `FAIL_CODE` before one succeeds.
const DRIVER: &str = r#"
let mut EV = 0
let mut COMMIT_FAILS = 0
let mut FAIL_CODE = 224146763825
let mut LOCKS = 0
let mut NOTIFIED = 0

fn ev(d: i64) -> i64 {
    EV = EV * 10 + d
    0
}

fn work(tx: i64) -> i64 {
    ev(8)
}

impl Tx for host {
    fn tx_begin(conn: i64, isolation: i64) -> i64 {
        ev(1)
        100 + isolation
    }
    fn tx_commit(tx: i64) -> i64 {
        ev(2)
        if COMMIT_FAILS > 0 {
            COMMIT_FAILS = COMMIT_FAILS - 1
            FAIL_CODE
        } else {
            0
        }
    }
    fn tx_rollback(tx: i64) -> i64 { ev(3) }
    fn tx_savepoint(tx: i64, name: string) -> i64 { ev(4) }
    fn tx_release(tx: i64, name: string) -> i64 { ev(5) }
    fn tx_rollback_to(tx: i64, name: string) -> i64 { ev(6) }
    fn tx_lock_row(tx: i64, sql: string, key: i64, mode: i64) -> i64 {
        ev(7)
        LOCKS = LOCKS * 10 + mode
        key
    }
    fn tx_exec(tx: i64, sql: string, args: i64[]) -> i64 { ev(8) }
    fn tx_query(tx: i64, sql: string, args: i64[], out: i64[]) -> i64 { 0 }
    fn tx_sleep_ms(ms: i64) -> i64 { ev(9) }
}

use Tx

// 1 Committed, 2 RolledBack, 3 Exhausted, 4 Failed; the code of the last two goes to CODE.
let mut CODE = 0
fn kind(o: TxOutcome) -> i64 {
    match o {
        Committed => 1,
        RolledBack(c) => {
            CODE = c
            2
        }
        Exhausted => 3,
        Failed(c) => {
            CODE = c
            4
        }
    }
}
"#;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("transaction-lowering-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn run_sondc(entry: &Path, out_bin: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(entry)
        .arg("-o")
        .arg(out_bin)
        .output()
        .expect("sondc must be runnable");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    (out.status.success(), said)
}

/// The library, the fake driver, then `rest`.
fn program(rest: &str) -> String {
    format!("{LIBRARY}\n{DRIVER}\n{rest}\n")
}

/// Compiles `rest` after the library and the driver, runs it, and requires exit code 0.
fn runs_clean(kind: &str, rest: &str) {
    let src = program(rest);
    let dir = case_dir(kind);
    let entry = dir.join("prog.snd");
    std::fs::write(&entry, &src).expect("the test source must be writable");
    let bin = dir.join("prog.bin");
    let (ok, said) = run_sondc(&entry, &bin);
    assert!(ok, "`{kind}` must compile, but sondc refused it:\n{said}\n--- program:\n{rest}");
    let out = Command::new(&bin).output().expect("the compiled program must run");
    let code = out.status.code().expect("the program must exit, not die on a signal");
    assert_eq!(code, 0, "`{kind}`: the check numbered {code} failed\n--- program:\n{rest}");
}

/// Compiles `src` as it is, which must be refused with `code` and every one of `hints`.
fn refused_as_is(kind: &str, src: &str, code: &str, hints: &[&str]) {
    let dir = case_dir(kind);
    let entry = dir.join("prog.snd");
    std::fs::write(&entry, src).expect("the test source must be writable");
    let bin = dir.join("prog.bin");
    let (ok, said) = run_sondc(&entry, &bin);
    assert!(!ok, "`{kind}` must NOT compile, but sondc accepted it\n--- program:\n{src}");
    assert!(said.contains(code), "`{kind}`: the refusal must carry {code}, got: {said}");
    for h in hints {
        assert!(said.contains(h), "`{kind}`: the refusal must mention `{h}`, got: {said}");
    }
}

fn refused(kind: &str, rest: &str, code: &str, hints: &[&str]) {
    refused_as_is(kind, &program(rest), code, hints)
}

// ── what runs ────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_body_that_ends_normally_commits() {
    runs_clean(
        "commit",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        work(tx)\n    }\n    \
         if kind(o) != 1 { return 1 }\n    if EV != 182 { return 2 }\n    0\n}",
    );
}

#[test]
fn the_isolation_level_reaches_the_driver() {
    runs_clean(
        "isolation",
        "fn main() -> i64 {\n    let o = transaction tx in 7 isolation serializable {\n        \
         if tx != 103 { rollback 1 }\n        work(tx)\n    }\n    if kind(o) != 1 { return 1 }\n    0\n}",
    );
}

#[test]
fn rollback_ends_the_transaction_with_its_code_and_skips_the_rest() {
    runs_clean(
        "rollback",
        "fn run(bad: i64) -> TxOutcome {\n    transaction tx in 7 {\n        work(tx)\n        \
         if bad > 0 { rollback 7 }\n        work(tx)\n    }\n}\n\
         fn main() -> i64 {\n    if kind(run(1)) != 2 { return 1 }\n    if CODE != 7 { return 2 }\n    \
         if EV != 183 { return 3 }\n    0\n}",
    );
}

#[test]
fn a_rollback_inside_a_loop_of_the_body_leaves_the_whole_transaction() {
    runs_clean(
        "rollback-in-loop",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        for i in 0..5 {\n            \
         work(tx)\n            if i == 2 { rollback 3 }\n        }\n        work(tx)\n    }\n    \
         if kind(o) != 2 { return 1 }\n    if CODE != 3 { return 2 }\n    if EV != 18883 { return 3 }\n    0\n}",
    );
}

#[test]
fn a_serialization_failure_is_retried_up_to_the_bound() {
    runs_clean(
        "retry",
        "fn main() -> i64 {\n    COMMIT_FAILS = 2\n    let o = transaction tx in 7 retry 3 {\n        \
         work(tx)\n    }\n    if kind(o) != 1 { return 1 }\n    if EV != 18291829182 { return 2 }\n    0\n}",
    );
}

#[test]
fn retries_used_up_give_exhausted() {
    runs_clean(
        "exhausted",
        "fn main() -> i64 {\n    COMMIT_FAILS = 5\n    let o = transaction tx in 7 retry 1 {\n        \
         work(tx)\n    }\n    if kind(o) != 3 { return 1 }\n    if EV != 1829182 { return 2 }\n    0\n}",
    );
}

#[test]
fn any_other_commit_error_is_failed_with_its_code_and_no_retry() {
    runs_clean(
        "failed",
        "fn main() -> i64 {\n    COMMIT_FAILS = 1\n    FAIL_CODE = 42\n    let o = transaction tx in 7 retry 3 {\n        \
         work(tx)\n    }\n    if kind(o) != 4 { return 1 }\n    if CODE != 42 { return 2 }\n    \
         if EV != 182 { return 3 }\n    0\n}",
    );
}

#[test]
fn a_false_ensures_rolls_back_with_e2230() {
    runs_clean(
        "ensures",
        "fn balanced(tx: i64, n: i64) -> bool { n == 0 }\n\
         fn run(n: i64) -> TxOutcome {\n    transaction tx in 7 ensures { balanced(tx, n) } {\n        work(tx)\n    }\n}\n\
         fn main() -> i64 {\n    if kind(run(0)) != 1 { return 1 }\n    EV = 0\n    if kind(run(5)) != 4 { return 2 }\n    \
         if CODE != 2230 { return 3 }\n    if EV != 183 { return 4 }\n    0\n}",
    );
}

#[test]
fn rollback_to_a_savepoint_undoes_only_the_savepoint() {
    runs_clean(
        "savepoint",
        "fn run(bad: i64) -> TxOutcome {\n    transaction tx in 7 {\n        work(tx)\n        \
         savepoint items {\n            work(tx)\n            if bad > 0 { rollback to items }\n            work(tx)\n        }\n        \
         work(tx)\n    }\n}\n\
         fn main() -> i64 {\n    if kind(run(1)) != 1 { return 1 }\n    if EV != 18486582 { return 2 }\n    \
         EV = 0\n    if kind(run(0)) != 1 { return 3 }\n    if EV != 18488582 { return 4 }\n    0\n}",
    );
}

#[test]
fn after_commit_runs_once_after_a_commit_and_never_after_a_rollback() {
    runs_clean(
        "after-commit",
        "fn run(bad: i64) -> TxOutcome {\n    transaction tx in 7 {\n        work(tx)\n        \
         after commit {\n            NOTIFIED = NOTIFIED + 1\n        }\n        if bad > 0 { rollback 1 }\n    }\n}\n\
         fn main() -> i64 {\n    if kind(run(1)) != 2 { return 1 }\n    if NOTIFIED != 0 { return 2 }\n    \
         if kind(run(0)) != 1 { return 3 }\n    if NOTIFIED != 1 { return 4 }\n    0\n}",
    );
}

#[test]
fn a_nested_transaction_is_a_savepoint_of_the_outer_one() {
    runs_clean(
        "nested",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        let inner = transaction t2 in tx {\n            \
         work(t2)\n            rollback 5\n        }\n        if kind(inner) != 2 { rollback 9 }\n    }\n    \
         if kind(o) != 1 { return 1 }\n    if EV != 148652 { return 2 }\n    0\n}",
    );
}

#[test]
fn for_update_locks_the_row_in_the_mode_written() {
    runs_clean(
        "for-update",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        \
         let a = for update tx_row(tx, \"select n from stock where id = $1\", 42)\n        \
         let b = for update tx_row(tx, \"select n from stock where id = $1\", 43) nowait\n        \
         let c = for update tx_row(tx, \"select n from stock where id = $1\", 44) skip locked\n        \
         if a + b + c != 129 { rollback 1 }\n    }\n    \
         if kind(o) != 1 { return 1 }\n    if LOCKS != 12 { return 2 }\n    if EV != 17772 { return 3 }\n    0\n}",
    );
}

// ── what is refused ──────────────────────────────────────────────────────────────────────────

#[test]
fn a_dropped_outcome_is_refused() {
    refused(
        "e2220-stmt",
        "fn main() -> i64 {\n    transaction tx in 7 {\n        work(tx)\n    }\n    0\n}",
        "E2220",
        &[],
    );
    refused(
        "e2220-unread",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        work(tx)\n    }\n    0\n}",
        "E2220",
        &["`o`"],
    );
}

#[test]
fn return_break_and_continue_may_not_leave_the_body() {
    refused(
        "e2221-return",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        return 1\n    }\n    kind(o)\n}",
        "E2221",
        &["return"],
    );
    refused(
        "e2221-break",
        "fn main() -> i64 {\n    for {\n        let o = transaction tx in 7 {\n            break\n        }\n        \
         if kind(o) == 1 { break }\n    }\n    0\n}",
        "E2221",
        &["break"],
    );
}

#[test]
fn rollback_to_names_an_enclosing_savepoint() {
    refused(
        "e2222",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        savepoint a {\n            work(tx)\n        }\n        \
         rollback to a\n    }\n    kind(o)\n}",
        "E2222",
        &["`rollback to a`"],
    );
}

#[test]
fn a_nested_transaction_does_not_retry() {
    refused(
        "e2223",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        let i = transaction t2 in tx retry 2 {\n            \
         work(t2)\n        }\n        if kind(i) != 1 { rollback 1 }\n    }\n    kind(o)\n}",
        "E2223",
        &["retry"],
    );
}

#[test]
fn the_body_does_not_write_outward() {
    refused(
        "e2224-local",
        "fn main() -> i64 {\n    let mut total = 0\n    let o = transaction tx in 7 {\n        total = total + work(tx)\n    }\n    \
         kind(o) + total\n}",
        "E2224",
        &["`total`"],
    );
    refused(
        "e2224-global",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        NOTIFIED = 1\n    }\n    kind(o)\n}",
        "E2224",
        &["`NOTIFIED`"],
    );
}

#[test]
fn no_thread_starts_inside_the_body() {
    refused(
        "e2226",
        "fn side() -> i64 { 1 }\nfn main() -> i64 {\n    let o = transaction tx in 7 {\n        spawn side()\n    }\n    kind(o)\n}",
        "E2226",
        &[],
    );
}

#[test]
fn a_query_that_already_locks_is_refused() {
    refused(
        "e2228",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        \
         let a = for update tx_row(tx, \"select n from stock where id = $1 FOR UPDATE\", 42)\n        \
         if a != 42 { rollback 1 }\n    }\n    kind(o)\n}",
        "E2228",
        &[],
    );
}

#[test]
fn retry_without_a_literal_is_refused_by_the_compiler() {
    refused(
        "e2231",
        "fn main() -> i64 {\n    let n = 3\n    let o = transaction tx in 7 retry n {\n        work(tx)\n    }\n    kind(o)\n}",
        "E2231",
        &["literal"],
    );
}

#[test]
fn a_transaction_without_the_library_names_it() {
    refused_as_is(
        "no-library",
        "fn run() -> TxOutcome {\n    transaction tx in 7 {\n        tx_exec(tx)\n    }\n}\nfn main() -> i64 { 0 }\n",
        "TxOutcome",
        &["any/db/tx.snd"],
    );
}

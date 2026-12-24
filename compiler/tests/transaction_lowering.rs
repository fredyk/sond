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
let mut KEYS = 0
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
        KEYS = KEYS * 100 + key % 100
        key
    }
    fn tx_rows_ordered(tx: i64, sql: string, keys: i64[], mode: i64, out: i64[]) -> i64 {
        let mut locked = 0
        let mut at = tx_key_after(keys, 0, true)
        for at >= 0 && at < keys.len {
            let k = keys[at]
            let got = tx_lock_row(tx, sql, k, mode)
            if got != 0 - 1 { locked = locked + 1 }
            tx_spread(keys, k, got, out)
            at = tx_key_after(keys, k, false)
        }
        locked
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

// ── B3: effects that cannot be undone (E2225), locks that escape (E2227), lock order (E2229) ────

/// `rest` in an `unsafe` file, after the library and the driver: the raw `syscall`s of these
/// programs are allowed there (RFC-0025), so what refuses them is the transaction alone.
fn unsafe_program(rest: &str) -> String {
    format!("unsafe\n{}", program(&format!("let SYS_write = 1\nlet SYS_getpid = 39\n{rest}")))
}

#[test]
fn an_irreversible_effect_reached_from_the_body_is_refused_with_its_path() {
    refused(
        "e2225-print",
        "fn log_line(n: i64) -> i64 {\n    print_int(n)\n    0\n}\nfn audit(n: i64) -> i64 { log_line(n) }\n\
         fn main() -> i64 {\n    let o = transaction tx in 7 {\n        audit(5)\n    }\n    kind(o)\n}",
        "E2225",
        &["audit", "log_line", "print_int", "after commit"],
    );
    refused_as_is(
        "e2225-write",
        &unsafe_program(
            "fn say(b: u8[]) -> i64 {\n    unsafe { syscall(SYS_write, 1, b, b.len) }\n}\n\
             fn main() -> i64 {\n    let msg: u8[2]\n    let o = transaction tx in 7 {\n        say(msg)\n    }\n    kind(o)\n}",
        ),
        "E2225",
        &["say", "SYS_write"],
    );
    refused_as_is(
        "e2225-raw-number",
        &unsafe_program(
            "fn raw() -> i64 {\n    unsafe { syscall(62, 1, 9) }\n}\n\
             fn main() -> i64 {\n    let o = transaction tx in 7 {\n        raw()\n    }\n    kind(o)\n}",
        ),
        "E2225",
        &["raw", "syscall"],
    );
    refused(
        "e2225-spawn",
        "fn side() -> i64 { 1 }\nfn background() -> i64 {\n    spawn side()\n    0\n}\n\
         fn main() -> i64 {\n    let o = transaction tx in 7 {\n        background()\n    }\n    kind(o)\n}",
        "E2225",
        &["background", "spawn"],
    );
}

#[test]
fn what_stays_inside_the_process_is_allowed_in_the_body() {
    // `getpid` changes nothing outside: a helper that makes it is no effect on the world.
    let src = unsafe_program(
        "fn me() -> i64 {\n    unsafe { syscall(SYS_getpid) }\n}\n\
         fn main() -> i64 {\n    let o = transaction tx in 7 {\n        if me() <= 0 { rollback 1 }\n        work(tx)\n    }\n    \
         if kind(o) != 1 { return 1 }\n    0\n}",
    );
    let dir = case_dir("e2225-local");
    let entry = dir.join("prog.snd");
    std::fs::write(&entry, &src).expect("the test source must be writable");
    let bin = dir.join("prog.bin");
    let (ok, said) = run_sondc(&entry, &bin);
    assert!(ok, "a syscall with no effect outside the process must be allowed:\n{said}");
    let code = Command::new(&bin).status().expect("the program must run").code();
    assert_eq!(code, Some(0));
}

#[test]
fn an_irreversible_effect_is_allowed_after_commit_and_through_the_two_attributes() {
    runs_clean(
        "e2225-allowed",
        "fn log_line(n: i64) -> i64 {\n    print_int(n)\n    0\n}\n\
         #[idempotent]\nfn upsert_log(n: i64) -> i64 { log_line(n) }\n\
         #[effect(reversible)]\nfn through_tx(n: i64) -> i64 { log_line(n) }\n\
         fn main() -> i64 {\n    let o = transaction tx in 7 {\n        upsert_log(1)\n        through_tx(2)\n        \
         after commit {\n            log_line(3)\n            NOTIFIED = 1\n        }\n    }\n    \
         if kind(o) != 1 { return 1 }\n    if NOTIFIED != 1 { return 2 }\n    0\n}",
    );
}

#[test]
fn a_lock_may_not_escape_its_transaction() {
    let q = "\"select n from stock where id = $1\"";
    refused(
        "e2227-after-commit",
        &format!(
            "fn main() -> i64 {{\n    let o = transaction tx in 7 {{\n        let a = for update tx_row(tx, {q}, 1)\n        \
             let b = a\n        after commit {{\n            NOTIFIED = b\n        }}\n    }}\n    kind(o)\n}}"
        ),
        "E2227",
        &["`b`"],
    );
    refused(
        "e2227-rollback-code",
        &format!(
            "fn main() -> i64 {{\n    let o = transaction tx in 7 {{\n        let a = for update tx_row(tx, {q}, 1)\n        \
             if a > 0 {{ rollback a }}\n    }}\n    kind(o)\n}}"
        ),
        "E2227",
        &["`a`"],
    );
    refused(
        "e2227-nested",
        &format!(
            "fn main() -> i64 {{\n    let o = transaction tx in 7 {{\n        let mut keep = 0\n        \
             let i = transaction t2 in tx {{\n            let a = for update tx_row(t2, {q}, 1)\n            keep = a\n        }}\n        \
             if kind(i) != 1 {{ rollback 1 }}\n        if keep < 0 {{ rollback 2 }}\n    }}\n    kind(o)\n}}"
        ),
        "E2227",
        &["`keep`"],
    );
}

#[test]
fn locks_taken_in_an_order_known_to_be_wrong_are_refused() {
    let q = "\"select n from stock where id = $1\"";
    refused(
        "e2229-literals",
        &format!(
            "fn main() -> i64 {{\n    let o = transaction tx in 7 {{\n        let a = for update tx_row(tx, {q}, 43)\n        \
             let b = for update tx_row(tx, {q}, 42)\n        if a + b == 0 {{ rollback 1 }}\n    }}\n    kind(o)\n}}"
        ),
        "E2229",
        &["43", "42", "tx_rows_ordered"],
    );
    refused(
        "e2229-offsets",
        &format!(
            "fn run(k: i64) -> TxOutcome {{\n    transaction tx in 7 {{\n        let a = for update tx_row(tx, {q}, k + 1)\n        \
             let b = for update tx_row(tx, {q}, k)\n        if a + b == 0 {{ rollback 1 }}\n    }}\n}}\nfn main() -> i64 {{ kind(run(3)) }}"
        ),
        "E2229",
        &[],
    );
    refused(
        "e2229-reversed",
        &format!(
            "fn pay(x: i64, y: i64) -> TxOutcome {{\n    transaction tx in 7 {{\n        let a = for update tx_row(tx, {q}, x)\n        \
             let b = for update tx_row(tx, {q}, y)\n        if a + b == 0 {{ rollback 1 }}\n    }}\n}}\n\
             fn both(x: i64, y: i64) -> i64 {{\n    let o = transaction tx in 7 {{\n        let a = for update tx_row(tx, {q}, x)\n        \
             let b = for update tx_row(tx, {q}, y)\n        if a + b == 0 {{ rollback 1 }}\n    }}\n    \
             let p = transaction tx in 7 {{\n        let c = for update tx_row(tx, {q}, y)\n        \
             let d = for update tx_row(tx, {q}, x)\n        if c + d == 0 {{ rollback 1 }}\n    }}\n    kind(o) + kind(p)\n}}\n\
             fn main() -> i64 {{ both(1, 2) + kind(pay(1, 2)) }}"
        ),
        "E2229",
        &["`x`", "`y`", "other way"],
    );
    refused(
        "e2229-ranks",
        "#[lock_rank(1)]\nlet ACCOUNTS: string = \"select balance from accounts where id = $1\"\n\
         #[lock_rank(2)]\nlet ORDERS: string = \"select total from orders where id = $1\"\n\
         fn main() -> i64 {\n    let o = transaction tx in 7 {\n        let a = for update tx_row(tx, ORDERS, 1)\n        \
         let b = for update tx_row(tx, ACCOUNTS, 2)\n        if a + b == 0 { rollback 1 }\n    }\n    kind(o)\n}",
        "E2229",
        &["ORDERS", "ACCOUNTS", "rank"],
    );
}

#[test]
fn locks_in_ascending_or_undecidable_order_run() {
    runs_clean(
        "e2229-fine",
        "#[lock_rank(1)]\nlet ACCOUNTS: string = \"select balance from accounts where id = $1\"\n\
         #[lock_rank(2)]\nlet ORDERS: string = \"select total from orders where id = $1\"\n\
         fn transfer(from: i64, to: i64) -> TxOutcome {\n    transaction tx in 7 {\n        \
         let lo = if from < to { from } else { to }\n        let hi = if from < to { to } else { from }\n        \
         let a = for update tx_row(tx, ACCOUNTS, lo)\n        let b = for update tx_row(tx, ACCOUNTS, hi)\n        \
         let c = for update tx_row(tx, ORDERS, 9)\n        if a + b + c == 0 { rollback 1 }\n    }\n}\n\
         fn main() -> i64 {\n    if kind(transfer(5, 3)) != 1 { return 1 }\n    if KEYS != 30509 { return 2 }\n    0\n}",
    );
}

#[test]
fn tx_rows_ordered_locks_its_keys_in_ascending_order() {
    runs_clean(
        "rows-ordered",
        "fn main() -> i64 {\n    let o = transaction tx in 7 {\n        let mut keys: i64[3]\n        keys[0] = 25\n        keys[1] = 23\n        keys[2] = 24\n        \
         let mut got: i64[3]\n        let r = tx_rows_ordered(tx, \"select n from stock where id = $1\", keys, 1, got)\n        \
         if r != 3 { rollback 1 }\n        if got[0] != 25 || got[1] != 23 || got[2] != 24 { rollback 2 }\n    }\n    \
         if kind(o) != 1 { return 1 }\n    if KEYS != 232425 { return 2 }\n    if LOCKS != 111 { return 3 }\n    0\n}",
    );
}

#[test]
fn a_deadlock_at_commit_is_resolved_by_the_retry() {
    // The second transaction of a deadlock pair is the one the server chooses to abort: its commit
    // reports 40P01, and the retry runs it again after the other one has finished.
    runs_clean(
        "deadlock-retry",
        "fn main() -> i64 {\n    COMMIT_FAILS = 1\n    FAIL_CODE = TX_DEADLOCK\n    let o = transaction tx in 7 retry 2 {\n        \
         let a = for update tx_row(tx, \"select n from stock where id = $1\", 1)\n        \
         let b = for update tx_row(tx, \"select n from stock where id = $1\", 2)\n        if a + b == 0 { rollback 1 }\n        work(tx)\n    }\n    \
         if kind(o) != 1 { return 1 }\n    if EV != 17782917782 { return 2 }\n    0\n}",
    );
}

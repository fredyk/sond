// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0022 part B, phase 2: transactions as control flow. These are PARSER-level tests for the
//! surface of RFC-0022 sections 5 and 7:
//!
//!   let o = transaction tx in db [isolation LEVEL] [retry N] [ensures { .. }] { BODY }
//!   savepoint NAME { .. }          rollback to NAME          rollback [CODE]
//!   after commit { .. }            for update CALL [nowait | skip locked]
//!
//! They go through the library parser and read the AST's debug form, which names the nodes of
//! section 7.9 of the RFC: `Transaction`, `Savepoint`, `Rollback`, `RollbackTo`, `AfterCommit`
//! and `ForUpdate` (with `NoWait` / `SkipLocked`). What a transaction does when it runs is in
//! `transaction_lowering.rs`.
//!
//! The words are contextual: a program that already uses `transaction`, `savepoint`, `rollback`
//! or `commit` as a name keeps compiling, which the last two tests hold.

use sondc::lexer::tokenize;
use sondc::parser::Parser;

/// Parses `src` as a whole program. `Ok` carries the AST's debug form, `Err` the refusal.
fn parse(src: &str) -> Result<String, String> {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let res = std::panic::catch_unwind(|| {
        let mut p = Parser::new(tokenize(src));
        format!("{:?}", p.parse_program())
    });
    std::panic::set_hook(prev);
    res.map_err(|e| {
        if let Some(p) = e.downcast_ref::<sondc::parser::ParsePanic>() {
            p.message.clone()
        } else if let Some(s) = e.downcast_ref::<String>() {
            s.clone()
        } else if let Some(s) = e.downcast_ref::<&str>() {
            s.to_string()
        } else {
            "a parse refusal with no message".to_string()
        }
    })
}

/// Parses `src`, which must be accepted, and checks that its AST mentions every one of `nodes`.
fn assert_parses_to(src: &str, nodes: &[&str]) {
    let ast = match parse(src) {
        Ok(a) => a,
        Err(e) => panic!("must parse, but the parser refused it: {e}\n--- source:\n{src}"),
    };
    for n in nodes {
        assert!(ast.contains(n), "the AST must contain `{n}`:\n{ast}\n--- source:\n{src}");
    }
}

/// Parses `src`, which must be refused with a message that mentions every one of `hints`.
fn assert_refused(src: &str, hints: &[&str]) {
    match parse(src) {
        Ok(ast) => panic!("must be refused, but it parsed:\n{ast}\n--- source:\n{src}"),
        Err(e) => {
            for h in hints {
                assert!(e.contains(h), "the refusal must mention `{h}`, got: {e}");
            }
        }
    }
}

// ── the surface ───────────────────────────────────────────────────────────────────────────────

#[test]
fn a_transaction_block_binds_its_outcome() {
    assert_parses_to(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db {\n        tx_exec(tx, 1)\n    }\n    0\n}\n",
        &["Transaction", "\"tx\"", "Var(\"db\")"],
    );
}

#[test]
fn isolation_and_retry_are_clauses_of_the_header() {
    assert_parses_to(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db isolation serializable retry 3 {\n        tx_exec(tx, 1)\n    }\n    0\n}\n",
        &["Transaction", "Serializable", "retry: 3"],
    );
}

#[test]
fn the_three_isolation_levels_parse() {
    for (word, node) in [
        ("read_committed", "ReadCommitted"),
        ("repeatable_read", "RepeatableRead"),
        ("serializable", "Serializable"),
    ] {
        assert_parses_to(
            &format!(
                "fn f(db: Db) -> i64 {{\n    let o = transaction tx in db isolation {word} {{\n        tx_exec(tx, 1)\n    }}\n    0\n}}\n"
            ),
            &["Transaction", node],
        );
    }
}

#[test]
fn a_savepoint_block_and_a_rollback_to_it() {
    assert_parses_to(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db {\n        savepoint items {\n            if tx_exec(tx, 2) < 0 { rollback to items }\n        }\n    }\n    0\n}\n",
        &["Savepoint", "\"items\"", "RollbackTo"],
    );
}

#[test]
fn rollback_with_and_without_a_reason_code() {
    assert_parses_to(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db {\n        if tx_exec(tx, 1) < 0 { rollback 7 }\n        if tx_exec(tx, 2) < 0 { rollback }\n    }\n    0\n}\n",
        &["Rollback", "Int(7)"],
    );
}

#[test]
fn an_after_commit_hook_inside_the_body() {
    assert_parses_to(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db {\n        tx_exec(tx, 1)\n        after commit {\n            notify(1)\n        }\n    }\n    0\n}\n",
        &["AfterCommit", "notify"],
    );
}

#[test]
fn for_update_in_its_three_forms() {
    for (tail, node) in [("", "ForUpdate"), (" nowait", "NoWait"), (" skip locked", "SkipLocked")] {
        assert_parses_to(
            &format!(
                "fn f(db: Db) -> i64 {{\n    let o = transaction tx in db {{\n        let row = for update tx_row(tx, 1, 42){tail}\n        tx_exec(tx, 2)\n    }}\n    0\n}}\n"
            ),
            &["ForUpdate", node],
        );
    }
}

#[test]
fn a_transaction_states_what_must_hold_at_commit() {
    assert_parses_to(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db ensures { balanced(tx) } {\n        tx_exec(tx, 1)\n    }\n    0\n}\n",
        &["Transaction", "balanced"],
    );
}

#[test]
fn a_nested_transaction_parses() {
    assert_parses_to(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db {\n        let inner = transaction t2 in tx {\n            tx_exec(t2, 1)\n        }\n    }\n    0\n}\n",
        &["Transaction", "\"t2\""],
    );
}

#[test]
fn an_unknown_isolation_level_is_refused_naming_the_three() {
    assert_refused(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db isolation chaos {\n        tx_exec(tx, 1)\n    }\n    0\n}\n",
        &["read_committed", "repeatable_read", "serializable"],
    );
}

#[test]
fn retry_needs_a_literal_bound() {
    assert_refused(
        "fn f(db: Db, n: i64) -> i64 {\n    let o = transaction tx in db retry n {\n        tx_exec(tx, 1)\n    }\n    0\n}\n",
        &["retry", "literal"],
    );
}

#[test]
fn nowait_and_skip_locked_together_are_refused() {
    assert_refused(
        "fn f(db: Db) -> i64 {\n    let o = transaction tx in db {\n        let row = for update tx_row(tx, 1, 42) nowait skip locked\n    }\n    0\n}\n",
        &["nowait", "skip locked"],
    );
}

// ── the words are contextual ───────────────────────────────────────────────────────────────

#[test]
fn transaction_savepoint_rollback_and_commit_stay_usable_as_names() {
    assert_parses_to(
        "fn f() -> i64 {\n    let transaction = 1\n    let savepoint = 2\n    let rollback = 3\n    let commit = 4\n    transaction + savepoint + rollback + commit\n}\n",
        &["\"transaction\"", "\"savepoint\"", "\"rollback\"", "\"commit\""],
    );
}

#[test]
fn a_function_named_like_a_new_word_stays_callable() {
    assert_parses_to(
        "fn rollback(x: i64) -> i64 { x }\nfn f() -> i64 { rollback(2) }\n",
        &["\"rollback\""],
    );
}

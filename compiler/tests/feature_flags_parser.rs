// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Conditional compilation by feature flags: the parser side.
//!
//! A top-level item gated with `#[feature(NAME)]` reaches the rest of the pipeline only when the
//! feature is active; `#[feature(!NAME)]` only when it is not. An item that is gated out is
//! never parsed into the program, so neither its symbol nor its string literals can reach the
//! binary: the exclusion happens before codegen, not as a strip afterwards. A feature is declared
//! with a top-level `feature NAME;`, and gating a name nothing declares is a compile error.

use sondc::ast::{Function, Global, StructDef};
use sondc::lexer::tokenize_located;
use sondc::parser::{ParsePanic, Parser};
use sondc::token::Token;
use std::collections::HashSet;

/// Parses a program with the given active features. `declared` is left empty on purpose, so the
/// parser's own discovery of `feature NAME;` declarations is what makes gating legal.
fn parse_with(src: &str, active: &[&str]) -> (Vec<Function>, Vec<Global>, Vec<StructDef>) {
    let (toks, lines, cols) = tokenize_located(src);
    let mut p = Parser::with_positions(toks, lines, cols);
    let active: HashSet<String> = active.iter().map(|s| s.to_string()).collect();
    p.set_features(active, HashSet::new());
    let funcs = p.parse_program();
    let globals = p.take_globals();
    let structs = p.take_structs();
    (funcs, globals, structs)
}

/// Parses a program expecting the parser to refuse it, returning the refusal.
fn parse_err(src: &str, active: &[&str]) -> ParsePanic {
    let (toks, lines, cols) = tokenize_located(src);
    let mut p = Parser::with_positions(toks, lines, cols);
    let active: HashSet<String> = active.iter().map(|s| s.to_string()).collect();
    p.set_features(active, HashSet::new());
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.parse_program()))
        .expect_err("the program must be refused");
    std::panic::set_hook(prev);
    *err
        .downcast::<ParsePanic>()
        .expect("a parse refusal must carry a structured position")
}

#[test]
fn hash_is_its_own_token() {
    let (toks, _, _) = tokenize_located("#[feature(x)]\n");
    assert_eq!(toks.first(), Some(&Token::Hash), "`#` tokenizes to Hash: {toks:?}");
}

#[test]
fn gated_fn_is_present_with_its_feature() {
    let src = "feature premium;\n#[feature(premium)]\nfn secret() -> i64 { 1 }\nfn main() -> i64 { 0 }\n";
    let (funcs, _, _) = parse_with(src, &["premium"]);
    assert!(
        funcs.iter().any(|f| f.name == "secret"),
        "with --feature=premium the gated fn is in the program: {:?}",
        funcs.iter().map(|f| &f.name).collect::<Vec<_>>()
    );
}

#[test]
fn gated_fn_is_absent_without_its_feature() {
    let src = "feature premium;\n#[feature(premium)]\nfn secret() -> i64 { 1 }\nfn main() -> i64 { 0 }\n";
    let (funcs, _, _) = parse_with(src, &[]);
    assert!(
        !funcs.iter().any(|f| f.name == "secret"),
        "without the feature the gated fn is NOT in the program: {:?}",
        funcs.iter().map(|f| &f.name).collect::<Vec<_>>()
    );
    assert!(
        funcs.iter().any(|f| f.name == "main"),
        "the ungated fn stays"
    );
}

#[test]
fn negated_gate_is_present_only_without_the_feature() {
    let src = "feature premium;\n#[feature(!premium)]\nfn generic() -> i64 { 1 }\nfn main() -> i64 { 0 }\n";
    let (with, _, _) = parse_with(src, &["premium"]);
    assert!(
        !with.iter().any(|f| f.name == "generic"),
        "with the feature the negated item is excluded"
    );
    let (without, _, _) = parse_with(src, &[]);
    assert!(
        without.iter().any(|f| f.name == "generic"),
        "without the feature the negated item is included"
    );
}

#[test]
fn gating_covers_let_globals_and_structs() {
    let src = "feature premium;\n\
               #[feature(premium)]\nlet SECRET_KEY = 7\n\
               #[feature(premium)]\nstruct Vault { n: i64 }\n\
               fn main() -> i64 { 0 }\n";
    let (_, g_on, s_on) = parse_with(src, &["premium"]);
    assert!(g_on.iter().any(|g| g.name == "SECRET_KEY"), "gated global present with feature");
    assert!(s_on.iter().any(|s| s.name == "Vault"), "gated struct present with feature");

    let (_, g_off, s_off) = parse_with(src, &[]);
    assert!(!g_off.iter().any(|g| g.name == "SECRET_KEY"), "gated global absent without feature");
    assert!(!s_off.iter().any(|s| s.name == "Vault"), "gated struct absent without feature");
}

#[test]
fn a_gate_on_an_undeclared_feature_is_an_error() {
    // `typo` is never declared with a `feature typo;`.
    let src = "feature premium;\n#[feature(typo)]\nfn x() -> i64 { 1 }\nfn main() -> i64 { 0 }\n";
    let err = parse_err(src, &[]);
    assert!(
        err.message.contains("typo"),
        "the refusal names the undeclared feature: {}",
        err.message
    );
}

#[test]
fn an_unknown_attribute_is_refused_naming_it() {
    // A Rust attribute copied into Sond (`#[no_main]`) now lexes, so the parser is where it has to
    // be turned back: loudly, naming the attribute, never swallowing the declaration after it.
    let err = parse_err("#[no_main]\nfn f() -> i64 { 0 }\n", &[]);
    assert!(
        err.message.contains("no_main") && err.message.contains("feature"),
        "the refusal names the bad attribute and points at `feature`: {}",
        err.message
    );
}

#[test]
fn feature_flags_from_args_reads_the_equals_form_without_duplicates() {
    let args = vec![
        "sondc".to_string(),
        "app.snd".to_string(),
        "--feature=premium".to_string(),
        "--feature=beta".to_string(),
        "--feature=premium".to_string(),
    ];
    assert_eq!(
        sondc::feature_flags_from_args(&args),
        vec!["premium".to_string(), "beta".to_string()],
        "every --feature=NAME, in order, deduplicated"
    );
}

#[test]
fn an_active_feature_that_is_not_declared_is_rejected() {
    let declared: HashSet<String> = ["premium".to_string()].into_iter().collect();
    assert!(
        sondc::validate_active_features(&["premium".to_string()], &declared).is_ok(),
        "a declared feature is accepted"
    );
    let err = sondc::validate_active_features(&["beta".to_string()], &declared)
        .expect_err("an undeclared --feature must be refused");
    assert!(err.contains("beta"), "the error names the bad feature: {err}");
}

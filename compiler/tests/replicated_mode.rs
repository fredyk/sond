// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Compile-time rules of replicated mode (RFC-0018): what the compiler refuses when a program is
//! built with `--replicas`. Each case parses a Sond source with the real lexer and parser and runs
//! the replicated-mode checks on it, so the positions and the names a person reads are the real ones.

use sondc::replicated::{check_replicated, parse_replica_list, strip_unreplicated};

fn refused(src: &str) -> String {
    match check_replicated(src) {
        Ok(()) => panic!("the replicated-mode check must refuse this program:\n{src}"),
        Err(e) => e,
    }
}

fn accepted(src: &str) {
    if let Err(e) = check_replicated(src) {
        panic!("the replicated-mode check must accept this program, it said: {e}\n{src}");
    }
}

#[test]
fn spawn_is_refused_in_replicated_mode() {
    let msg = refused("fn w() -> i64 { 0 }\nfn main() -> i64 {\n    spawn w()\n    0\n}\n");
    assert!(msg.contains("spawn"), "the message must name spawn: {msg}");
    assert!(msg.contains("replicated"), "the message must say why: {msg}");
}

#[test]
fn par_is_refused_in_replicated_mode() {
    let msg = refused("fn a() -> i64 { 1 }\nfn b() -> i64 { 2 }\nfn main() -> i64 {\n    par a() ~~ b()\n    0\n}\n");
    assert!(msg.contains("par"), "the message must name par: {msg}");
}

#[test]
fn a_direct_syscall_in_user_code_is_refused_as_not_intercepted() {
    let msg = refused("fn main() -> i64 {\n    syscall(0, 0, 0, 0)\n}\n");
    assert!(msg.contains("not intercepted"), "an input the MVP does not intercept must be an error: {msg}");
}

#[test]
fn a_library_call_that_reaches_a_syscall_is_refused() {
    let msg = refused(
        "fn raw_read() -> i64 { syscall(0, 0, 0, 0) }\nfn helper() -> i64 { raw_read() }\nfn main() -> i64 {\n    helper()\n}\n",
    );
    assert!(msg.contains("raw_read") || msg.contains("helper"), "the message must name the path: {msg}");
    assert!(msg.contains("not intercepted"), "{msg}");
}

#[test]
fn an_unreplicated_value_may_not_be_assigned_to_replicated_state() {
    let msg = refused(
        "let mut replicated = 0\nunreplicated let mut x = 0\nfn main() -> i64 {\n    replicated = x\n    replicated\n}\n",
    );
    assert!(msg.contains("unreplicated"), "{msg}");
    assert!(msg.contains("replicated"), "{msg}");
}

#[test]
fn an_unreplicated_value_may_not_steer_a_replicated_write_through_control_flow() {
    let msg = refused(
        "let mut replicated = 5\nunreplicated let mut x = 0\nfn main() -> i64 {\n    if x > 100 {\n        replicated = 0\n    }\n    replicated\n}\n",
    );
    assert!(msg.contains("unreplicated"), "{msg}");
}

#[test]
fn an_unreplicated_value_may_not_reach_replicated_state_through_a_local() {
    let msg = refused(
        "let mut replicated = 0\nunreplicated let mut x = 3\nfn main() -> i64 {\n    let y = x + 1\n    replicated = y\n    replicated\n}\n",
    );
    assert!(msg.contains("unreplicated"), "{msg}");
}

#[test]
fn an_unreplicated_value_may_not_reach_replicated_state_through_a_call() {
    let msg = refused(
        "let mut replicated = 0\nunreplicated let mut x = 3\nfn store(v: i64) -> i64 {\n    replicated = v\n    replicated\n}\nfn main() -> i64 {\n    store(x)\n}\n",
    );
    assert!(msg.contains("store"), "the message must name the callee: {msg}");
    assert!(msg.contains("unreplicated"), "{msg}");
}

#[test]
fn replicated_values_may_flow_into_unreplicated_state() {
    accepted(
        "let mut replicated = 7\nunreplicated let mut x = 0\nfn main() -> i64 {\n    x = replicated + 1\n    x\n}\n",
    );
}

#[test]
fn a_program_with_no_unreplicated_state_is_accepted() {
    accepted("let mut counter = 0\nfn bump() -> i64 {\n    counter = counter + 1\n    counter\n}\nfn main() -> i64 {\n    bump()\n}\n");
}

#[test]
fn strip_unreplicated_keeps_the_column_positions_and_names_the_variables() {
    let (out, names) = strip_unreplicated("unreplicated let mut x = 0\nlet mut y = 1\n");
    assert_eq!(out.lines().next().unwrap().len(), "unreplicated let mut x = 0".len());
    assert!(out.contains("let mut x = 0"), "{out}");
    assert_eq!(names, vec!["x".to_string()]);
}

#[test]
fn replica_list_accepts_ip_and_dns_names() {
    let list = parse_replica_list("127.0.0.1:7000,localhost:7001,node-b.example:7002").unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[1].host, "localhost");
    assert_eq!(list[1].port, 7001);
}

#[test]
fn replica_list_refuses_malformed_entries() {
    assert!(parse_replica_list("localhost").is_err(), "a missing port is an error");
    assert!(parse_replica_list("localhost:0").is_err(), "port 0 is not a replica port");
    assert!(parse_replica_list("localhost:70000").is_err(), "a port above 65535 is an error");
    assert!(parse_replica_list("").is_err(), "an empty list is an error");
}

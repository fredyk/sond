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

// ---- inputs reached through a port, and transactions (RFC-0018 section 7, RFC-0022 section 7.7) ----

fn library(path: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(path);
    std::fs::read_to_string(&p).unwrap_or_default()
}

/// A `Tx` driver and a `TxLog` provider that reach the kernel directly, as a real driver does.
const DRIVERS: &str = "\
impl Tx for host {
    fn tx_begin(conn: i64, isolation: i64) -> i64 { syscall(39) }
    fn tx_commit(tx: i64) -> i64 { syscall(39) }
    fn tx_rollback(tx: i64) -> i64 { syscall(39) }
    fn tx_savepoint(tx: i64, name: string) -> i64 { 0 }
    fn tx_release(tx: i64, name: string) -> i64 { 0 }
    fn tx_rollback_to(tx: i64, name: string) -> i64 { 0 }
    fn tx_lock_row(tx: i64, sql: string, key: i64, mode: i64) -> i64 { 0 }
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
    fn tx_exec(tx: i64, sql: string, args: i64[]) -> i64 { syscall(39) }
    fn tx_query(tx: i64, sql: string, args: i64[], out: i64[]) -> i64 { syscall(39) }
    fn tx_sleep_ms(ms: i64) -> i64 { 0 }
}
impl TxLog for host {
    fn tx_log_record(tx: i64, id: i64, tape: i64[], n: i64) -> i64 { syscall(39) }
    fn tx_log_resolve(conn: i64, id: i64, tape: i64[]) -> i64 { syscall(39) }
}
";

/// The transaction libraries, the drivers, the `use` lines given, then `rest`.
fn tx_program(uses: &str, rest: &str) -> String {
    format!(
        "{}\n{}\n{DRIVERS}\n{uses}\n{rest}\n",
        library("lib/any/db/tx.snd"),
        library("lib/any/db/tx_log.snd")
    )
}

const RUN_ONE: &str = "\
fn run(a: i64[]) -> TxOutcome {
    transaction tx in 1 {
        tx_exec(tx, \"update t set v = $1\", a)
    }
}
fn main() -> i64 {
    let a: i64[1]
    let o = run(a)
    0
}";

#[test]
fn a_transaction_on_the_tx_driver_is_an_intercepted_input() {
    accepted(&tx_program("use Tx\nuse TxLog", RUN_ONE));
}

const LOCK_SET: &str = "\
fn run(keys: i64[], got: i64[]) -> TxOutcome {
    transaction tx in 1 {
        tx_rows_ordered(tx, \"select v from t where k = $1\", keys, 0, got)
    }
}
fn main() -> i64 {
    let keys: i64[2]
    let got: i64[2]
    let o = run(keys, got)
    0
}";

// `tx_rows_ordered` is not one of the runtime's: the driver's runs on every replica, and each row
// lock it takes is a `tx_lock_row`, which the runtime intercepts and puts on the tape.
#[test]
fn a_set_of_rows_locked_in_key_order_goes_through_the_intercepted_row_locks() {
    accepted(&tx_program("use Tx\nuse TxLog", LOCK_SET));
}

#[test]
fn a_tx_rows_ordered_that_reaches_the_database_by_itself_is_not_intercepted() {
    let start = DRIVERS.find("    fn tx_rows_ordered").unwrap();
    let end = start + DRIVERS[start..].find("    fn tx_exec").unwrap();
    let drivers = format!(
        "{}    fn tx_rows_ordered(tx: i64, sql: string, keys: i64[], mode: i64, out: i64[]) -> i64 {{ syscall(39) }}\n{}",
        &DRIVERS[..start],
        &DRIVERS[end..]
    );
    let src = format!(
        "{}\n{}\n{drivers}\nuse Tx\nuse TxLog\n{LOCK_SET}\n",
        library("lib/any/db/tx.snd"),
        library("lib/any/db/tx_log.snd")
    );
    let msg = refused(&src);
    assert!(msg.contains("tx_rows_ordered"), "the message must name the driver function: {msg}");
    assert!(msg.contains("not intercepted"), "{msg}");
}

#[test]
fn a_replicated_program_that_uses_tx_must_also_use_tx_log() {
    let msg = refused(&tx_program("use Tx", RUN_ONE));
    assert!(msg.contains("TxLog"), "the message must name the missing port: {msg}");
    assert!(msg.contains("replicated"), "{msg}");
}

#[test]
fn a_raw_syscall_inside_a_transaction_body_is_not_intercepted() {
    let msg = refused(&tx_program(
        "use Tx\nuse TxLog",
        "fn run() -> TxOutcome {\n    transaction tx in 1 {\n        syscall(39)\n    }\n}\nfn main() -> i64 {\n    let o = run()\n    0\n}",
    ));
    assert!(msg.contains("not intercepted"), "{msg}");
}

#[test]
fn the_tx_log_port_is_the_runtime_s_and_not_the_program_s() {
    let msg = refused(&tx_program(
        "use Tx\nuse TxLog",
        "fn main() -> i64 {\n    let t: i64[4]\n    tx_log_resolve(1, 7, t)\n}",
    ));
    assert!(msg.contains("tx_log_resolve"), "the message must name the provider function: {msg}");
    assert!(msg.contains("not intercepted"), "{msg}");
}

#[test]
fn a_port_provider_that_reaches_a_syscall_is_not_intercepted() {
    let msg = refused(
        "pub port Clock {\n    fn clock_now() -> i64\n}\nimpl Clock for host {\n    fn clock_now() -> i64 { syscall(201) }\n}\n\
         use Clock\nfn main() -> i64 {\n    clock_now()\n}\n",
    );
    assert!(msg.contains("clock_now"), "the message must name the provider function: {msg}");
    assert!(msg.contains("not intercepted"), "{msg}");
}

#[test]
fn time_randomness_and_file_reads_have_interceptors() {
    use sondc::replicated::{TRUSTED_RUNTIME, check_replicated_with_trusted};
    for name in ["rep_time_ns", "rep_random", "rep_read_file"] {
        assert!(TRUSTED_RUNTIME.contains(&name), "`{name}` must be one of the runtime's interceptors");
    }
    let src = "fn main() -> i64 {\n    let b: u8[8]\n    rep_time_ns() + rep_random() + rep_read_file(\"/etc/hostname\", b, 8)\n}\n";
    if let Err(e) = check_replicated_with_trusted(src, TRUSTED_RUNTIME) {
        panic!("a program that reads the time, randomness and a file through the interceptors must be accepted: {e}");
    }
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Channels (RFC-0010 §4): a bounded, blocking, closable channel of fixed-size messages, in
//! `lib/x86_64/linux/channel.snd`, with move semantics checked by the compiler.
//!
//! `send(c, m)` copies the message into the channel and MOVES the buffer `m`: after the send the sender
//! may not read or write it until it is bound again, so a thread never keeps a live alias to bytes it
//! has handed over. The receiver gets a copy, and the slots live in process-shared memory, not in any
//! thread's arena, so a message never becomes a dangling pointer on the receiver. A pointer-typed
//! binding cannot be sent at all. Every case goes through the real `sondc` binary.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("channels-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    // `include` finds the standard library by walking up from the program's directory to a `lib/`.
    let lib = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib");
    std::os::unix::fs::symlink(lib, dir.join("lib")).expect("the scratch directory must link the lib");
    dir
}

fn program(case: &str, body: &str) -> PathBuf {
    let dir = case_dir(case);
    let p = dir.join("main.snd");
    std::fs::write(&p, body).expect("the test source must be writable");
    p
}

fn run_sondc(entry: &Path) -> (bool, String) {
    let out_bin = entry.with_extension("bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(entry)
        .arg("-o")
        .arg(&out_bin)
        .output()
        .expect("sondc must be runnable");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    (out.status.success(), said)
}

/// Compiles and runs the program. Asserts it compiles, and returns its exit status code.
fn exit_code(case: &str, body: &str) -> i32 {
    let entry = program(case, body);
    let (ok, said) = run_sondc(&entry);
    assert!(ok, "`{case}` must compile, but sondc refused it:\n{said}");
    let out = Command::new(entry.with_extension("bin"))
        .output()
        .expect("the compiled program must run");
    out.status.code().expect("the program must exit normally")
}

/// Compiles and returns the diagnostic, asserting the program is refused.
fn refuse(case: &str, body: &str) -> String {
    let entry = program(case, body);
    let (ok, said) = run_sondc(&entry);
    assert!(!ok, "`{case}` must NOT compile, but sondc accepted it:\n{said}");
    said
}

/// A refusal names the function, a line, the moved variable, and says how to fix it.
fn assert_names(said: &str, function: &str, variable: &str) {
    assert!(said.contains(&format!("`{function}`")), "names the function `{function}`:\n{said}");
    assert!(said.contains("line "), "names a line:\n{said}");
    assert!(said.contains(&format!("`{variable}`")), "names the variable `{variable}`:\n{said}");
    assert!(said.to_lowercase().contains("fix"), "says how to fix it:\n{said}");
}

const INCLUDE: &str = "include \"x86_64/linux/channel.snd\"\n";

#[test]
fn values_arrive_in_order_through_a_bounded_channel() {
    // Capacity 1 forces the sender to block on a full channel and the receiver on an empty one.
    let body = format!(
        "{INCLUDE}\
        fn producer(c: i64, n: i64) -> i64 {{\n\
            for i in 0..n {{\n\
                let m: i64[1]\n\
                m[0] = i\n\
                send(c, m)\n\
            }}\n\
            0\n\
        }}\n\
        fn main() -> i64 {{\n\
            let c = chan_new(1, 1)\n\
            spawn producer(c, 50)\n\
            let mut sum = 0\n\
            let mut got = 0\n\
            for got < 50 {{\n\
                let m: i64[1]\n\
                recv(c, m)\n\
                sum = sum + m[0]\n\
                got = got + 1\n\
            }}\n\
            if sum == 1225 {{ 0 }} else {{ 1 }}\n\
        }}\n"
    );
    assert_eq!(exit_code("in_order", &body), 0, "all 50 values arrive, in order, through capacity 1");
}

#[test]
fn close_lets_the_receiver_drain_then_reports_closed() {
    let body = format!(
        "{INCLUDE}\
        fn producer(c: i64) -> i64 {{\n\
            for i in 0..3 {{\n\
                let m: i64[1]\n\
                m[0] = i + 1\n\
                send(c, m)\n\
            }}\n\
            chan_close(c)\n\
            0\n\
        }}\n\
        fn main() -> i64 {{\n\
            let c = chan_new(4, 1)\n\
            spawn producer(c)\n\
            let mut got = 0\n\
            let mut more = 1\n\
            for more == 1 {{\n\
                let m: i64[1]\n\
                more = recv(c, m)\n\
                if more == 1 {{ got = got + 1 }}\n\
            }}\n\
            let late: i64[1]\n\
            late[0] = 9\n\
            let refused = send(c, late)\n\
            if got == 3 && refused == 1 {{ 0 }} else {{ 1 }}\n\
        }}\n"
    );
    assert_eq!(exit_code("close_drains", &body), 0, "three values, then closed, then send reports closed");
}

#[test]
fn two_producers_may_share_one_channel() {
    // Channel operations are synchronisation: two threads sending on one channel is not a data race.
    let body = format!(
        "{INCLUDE}\
        fn producer(c: i64, n: i64) -> i64 {{\n\
            for i in 0..n {{\n\
                let m: i64[1]\n\
                m[0] = 1\n\
                send(c, m)\n\
            }}\n\
            0\n\
        }}\n\
        fn main() -> i64 {{\n\
            let c = chan_new(2, 1)\n\
            spawn producer(c, 20)\n\
            spawn producer(c, 20)\n\
            let mut sum = 0\n\
            for sum < 40 {{\n\
                let m: i64[1]\n\
                recv(c, m)\n\
                sum = sum + m[0]\n\
            }}\n\
            0\n\
        }}\n"
    );
    assert_eq!(exit_code("two_producers", &body), 0);
}

#[test]
fn writing_a_buffer_after_sending_it_is_refused() {
    let said = refuse(
        "use_after_send",
        &format!(
            "{INCLUDE}\
            fn main() -> i64 {{\n\
                let c = chan_new(1, 1)\n\
                let m: i64[1]\n\
                m[0] = 1\n\
                send(c, m)\n\
                m[0] = 2\n\
                0\n\
            }}\n"
        ),
    );
    assert!(said.contains("moved"), "says the buffer was moved:\n{said}");
    assert!(said.contains("send"), "names the send that moved it:\n{said}");
    assert_names(&said, "main", "m");
}

#[test]
fn sending_one_buffer_every_turn_of_a_loop_is_refused() {
    let said = refuse(
        "send_in_loop",
        &format!(
            "{INCLUDE}\
            fn main() -> i64 {{\n\
                let c = chan_new(4, 1)\n\
                let m: i64[1]\n\
                for i in 0..3 {{\n\
                    send(c, m)\n\
                }}\n\
                0\n\
            }}\n"
        ),
    );
    assert_names(&said, "main", "m");
}

#[test]
fn a_fresh_buffer_each_turn_of_a_loop_is_accepted() {
    let body = format!(
        "{INCLUDE}\
        fn main() -> i64 {{\n\
            let c = chan_new(4, 1)\n\
            for i in 0..3 {{\n\
                let m: i64[1]\n\
                m[0] = i\n\
                send(c, m)\n\
            }}\n\
            0\n\
        }}\n"
    );
    assert_eq!(exit_code("fresh_each_turn", &body), 0);
}

#[test]
fn sending_a_pointer_binding_is_refused() {
    // A pointer is an address into some thread's memory; the receiver would dereference it after the
    // sender's arena may be gone. The message must be words, copied by value.
    let said = refuse(
        "send_pointer",
        &format!(
            "{INCLUDE}\
            struct Counter {{ n: i64 }}\n\
            fn publish(c: i64, p: *Counter) -> i64 {{\n\
                send(c, p)\n\
                0\n\
            }}\n\
            fn main() -> i64 {{\n\
                0\n\
            }}\n"
        ),
    );
    assert!(said.contains("pointer"), "says a pointer cannot be sent:\n{said}");
    assert_names(&said, "publish", "p");
}

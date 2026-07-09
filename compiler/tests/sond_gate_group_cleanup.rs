// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! A gate that ends must not leave the processes it forked behind.
//!
//! The harness forks servers and peers inside a test (a listener whose child waits in `accept`).
//! A test that fails or returns before the peer is served leaves that child alive, still in the
//! gate's process group, still holding its listening socket, and with its executable (the gate)
//! deleted along with the scratch directory. Such children can stay bound to 0.0.0.0 for weeks.
//! `sond` killed the group only when the deadline fired; a gate that
//! exited on its own returned without touching the group.

use sondc::scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Pids whose executable lives under `dir`, deleted or not.
fn running_from(dir: &Path) -> Vec<u32> {
    let mut found = Vec::new();
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if let Ok(exe) = std::fs::read_link(e.path().join("exe")) {
            if exe.starts_with(dir) {
                found.push(pid);
            }
        }
    }
    found
}

fn tree_with_forking_test(name: &str) -> Scratch {
    let base = Scratch::new(name);
    let out = Command::new("cp")
        .arg("-R")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib"))
        .arg(&base)
        .output()
        .unwrap();
    assert!(out.status.success(), "the tree needs a lib/ of its own");
    std::fs::create_dir_all(base.join("src")).unwrap();
    // The test passes at once and leaves a forked child asleep for ten minutes.
    std::fs::write(
        base.join("src/leaves_test.snd"),
        "unsafe\ninclude \"x86_64/linux/testing.snd\"\n\
         fn leave_a_sleeper() -> i64 {\n\
         unsafe { let pid = syscall(SYS_fork) }\n\
         if pid == 0 {\n let slp: i64[2]\n slp[0] = 600\n slp[1] = 0\n unsafe { syscall(SYS_nanosleep, slp, 0) }\n unsafe { syscall(SYS_exit, 0) }\n }\n\
         pid\n}\n\
         test \"leaves a sleeper\" { assert_eq(leave_a_sleeper() > 0, 1) }\n",
    )
    .unwrap();
    base
}

#[test]
fn a_gate_that_ends_on_its_own_takes_its_forked_children_with_it() {
    let base = tree_with_forking_test("sond-group");
    let tmp = Scratch::new("sond-group-tmp");
    // A file, not a pipe: a surviving child inherits the pipe and would hold this read open.
    let log = tmp.join("run.log");
    let sink = std::fs::File::create(&log).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_sond"))
        .env("TMPDIR", &*tmp)
        .arg("test")
        .arg("--timeout=300")
        .arg(base.join("src"))
        .stdin(Stdio::null())
        .stdout(sink.try_clone().unwrap())
        .stderr(sink)
        .status()
        .expect("sond runs");
    let left = running_from(&tmp);
    for pid in &left {
        let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
    }
    assert!(
        status.success(),
        "the gate itself passes:\n{}",
        std::fs::read_to_string(&log).unwrap_or_default()
    );
    assert!(left.is_empty(), "children of the gate outlived the run: {left:?}");
}

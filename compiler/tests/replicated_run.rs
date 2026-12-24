// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Runs replicated programs (RFC-0018): `sondc --replicas` builds the counter example, three
//! replica processes start on localhost, and a client talks to the leader's client port. Each test
//! runs its cluster on its own ports and holds a lock, so the clusters never overlap.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// One cluster at a time: every test binds the same client port.
static SERIAL: Mutex<()> = Mutex::new(());

/// The client port the counter example listens on, when it is the leader.
const CLIENT_PORT: u16 = 9100;

struct Cluster {
    children: Vec<Child>,
}

impl Drop for Cluster {
    fn drop(&mut self) {
        for c in &mut self.children {
            kill_tree(c);
        }
    }
}

/// Kills a child and every process it started (a replica run under strace has the replica as its
/// child: killing strace alone would leave the replica running and holding the ports).
fn kill_tree(child: &mut Child) {
    let mut kids: Vec<String> = Vec::new();
    if let Ok(tasks) = std::fs::read_dir(format!("/proc/{}/task", child.id())) {
        for t in tasks.flatten() {
            if let Ok(list) = std::fs::read_to_string(t.path().join("children")) {
                kids.extend(list.split_whitespace().map(|k| k.to_string()));
            }
        }
    }
    for k in kids {
        let _ = Command::new("sh").arg("-c").arg(format!("kill -9 {k}")).status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// How long the build of one example may take before the test fails instead of hanging.
const BUILD_DEADLINE: Duration = Duration::from_secs(300);

/// Runs a command, killing it and failing the test if it outlives `deadline`.
fn run_with_deadline(mut cmd: Command, deadline: Duration, what: &str) -> std::process::ExitStatus {
    let mut child = cmd.spawn().unwrap_or_else(|e| panic!("{what} must start: {e}"));
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("waiting on a child must work") {
            return status;
        }
        if started.elapsed() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{what} ran past its {}s deadline and was killed", deadline.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Builds the counter example with `--replicas` for the given Raft ports.
fn build_counter(out: &Path, raft_ports: &[u16]) -> PathBuf {
    let list: Vec<String> = raft_ports.iter().map(|p| format!("127.0.0.1:{p}")).collect();
    build_example("counter", out, &list)
}

/// Builds an example of examples/host/replicated with `--replicas` for replica entries written as the
/// program sees them ("host:port").
fn build_example(example: &str, out: &Path, list: &[String]) -> PathBuf {
    let src = repo().join(format!("examples/host/replicated/{example}.snd"));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sondc"));
    cmd.arg(&src)
        .arg(format!("--replicas={}", list.join(",")))
        .arg("-o")
        .arg(out);
    let status = run_with_deadline(cmd, BUILD_DEADLINE, "sondc --replicas");
    assert!(status.success(), "sondc --replicas must build the counter example");
    out.to_path_buf()
}

/// Starts replica `id` of the cluster, with its own state directory. Its output goes to
/// `replica-<id>.log` in the cluster's directory, so a failing test can print it.
fn start_replica(bin: &Path, id: usize, root: &Path) -> Child {
    let dir = root.join(format!("replica-{id}"));
    std::fs::create_dir_all(&dir).unwrap();
    let log = std::fs::File::create(root.join(format!("replica-{id}.log"))).unwrap();
    let err = log.try_clone().unwrap();
    Command::new(bin)
        .env("SOND_REPLICA_ID", id.to_string())
        .env("SOND_REPLICA_DIR", &dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("the replica must start")
}

/// The output of every replica so far, and whether each has exited (with its code), for a failure
/// message. A replica that exited names the runtime path it took: see rep_fatal in the runtime.
fn replica_logs(cluster: &mut Cluster, root: &Path) -> String {
    let n = cluster.children.len();
    (0..n)
        .map(|id| {
            let text = std::fs::read_to_string(root.join(format!("replica-{id}.log"))).unwrap_or_default();
            let state = match cluster.children[id].try_wait() {
                Ok(Some(status)) => format!("exited with {status}"),
                Ok(None) => "running".to_string(),
                Err(e) => format!("unknown ({e})"),
            };
            format!("--- replica {id} ({state}) ---\n{text}")
        })
        .collect()
}

fn start_cluster(tag: &str, raft_ports: &[u16]) -> (Cluster, PathBuf) {
    let list: Vec<String> = raft_ports.iter().map(|p| format!("127.0.0.1:{p}")).collect();
    start_cluster_list(tag, &list)
}

/// Starts a cluster whose replica entries are given as written ("host:port"), replica i at entry i.
fn start_cluster_list(tag: &str, list: &[String]) -> (Cluster, PathBuf) {
    start_example_cluster("counter", tag, list)
}

/// Starts a cluster of replicas of the named example. The binary is `replica` in the cluster's
/// directory, whichever example it was built from.
fn start_example_cluster(example: &str, tag: &str, list: &[String]) -> (Cluster, PathBuf) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("replicated-run-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let bin = build_example(example, &root.join("replica"), list);
    let children = (0..list.len()).map(|id| start_replica(&bin, id, &root)).collect();
    (Cluster { children }, root)
}

/// Kills replica `id` (SIGKILL) and reaps it. Its state directory stays on disk.
fn kill_replica(cluster: &mut Cluster, id: usize) {
    let c = &mut cluster.children[id];
    c.kill().expect("a replica must be killed");
    c.wait().expect("a killed replica must be reaped");
}

/// Starts replica `id` again on its own state directory.
fn restart_replica(cluster: &mut Cluster, root: &Path, id: usize) {
    cluster.children[id] = start_replica(&root.join("replica"), id, root);
}

/// One request to the counter: connect (retrying while the leader is not listening yet), send
/// "inc", and read the reply until the server closes. A failed connect is retried; a reply that
/// never arrives is not, because the request may already have been applied.
fn ask_counter(deadline: Duration) -> Option<String> {
    let started = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", CLIENT_PORT)) {
            Ok(mut s) => {
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                s.write_all(b"inc\n").ok()?;
                let mut reply = String::new();
                s.read_to_string(&mut reply).ok()?;
                return Some(reply.trim().to_string());
            }
            Err(_) if started.elapsed() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    }
}

#[test]
fn counter_replies_in_order_through_the_leader() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) = start_cluster("walking", &[7301, 7302, 7303]);
    for want in 1u64..=3 {
        let got = ask_counter(Duration::from_secs(15)).and_then(|s| s.parse::<u64>().ok());
        if got != Some(want) {
            panic!("the counter must answer {want} in order, got {got:?}\n{}", replica_logs(&mut cluster, &root));
        }
    }
}

/// Asks the counter and fails the test, with every replica's state, unless it answers `want`.
fn expect_counter(cluster: &mut Cluster, root: &Path, want: u64, deadline: Duration) {
    let got = ask_counter(deadline).and_then(|s| s.parse::<u64>().ok());
    if got != Some(want) {
        panic!("the counter must answer {want}, got {got:?}\n{}", replica_logs(cluster, root));
    }
}

#[test]
fn killing_the_leader_keeps_the_counter() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) = start_cluster("failover", &[7311, 7312, 7313]);
    for want in 1u64..=3 {
        expect_counter(&mut cluster, &root, want, Duration::from_secs(15));
    }
    // Replica 0 is the leader at the start. Kill it: a follower must be elected, replay the log it
    // holds, and answer the next request with the next number.
    cluster.children[0].kill().expect("the leader must be killed");
    cluster.children[0].wait().expect("the killed leader must be reaped");
    expect_counter(&mut cluster, &root, 4, Duration::from_secs(20));
    expect_counter(&mut cluster, &root, 5, Duration::from_secs(15));
}

/// Kills every replica of the cluster (SIGKILL), and starts them again on the same state directories.
fn restart_every_replica(cluster: &mut Cluster, root: &Path, n: usize) {
    for c in &mut cluster.children {
        c.kill().expect("a replica must be killed");
        c.wait().expect("a killed replica must be reaped");
    }
    let bin = root.join("replica");
    cluster.children = (0..n).map(|id| start_replica(&bin, id, root)).collect();
}

#[test]
fn restarting_every_replica_keeps_the_counter() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) = start_cluster("restart", &[7321, 7322, 7323]);
    for want in 1u64..=3 {
        expect_counter(&mut cluster, &root, want, Duration::from_secs(15));
    }
    for id in 0..3 {
        assert!(root.join(format!("replica-{id}/meta")).exists(), "replica {id} must keep its meta on disk");
        assert!(root.join(format!("replica-{id}/log")).exists(), "replica {id} must keep its log on disk");
    }
    restart_every_replica(&mut cluster, &root, 3);
    // The log on disk is the only memory the restarted replicas have: the counter must go on at 4.
    expect_counter(&mut cluster, &root, 4, Duration::from_secs(20));
    expect_counter(&mut cluster, &root, 5, Duration::from_secs(15));
}

#[test]
fn a_torn_tail_in_the_log_is_discarded_on_restart() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) = start_cluster("torn", &[7331, 7332, 7333]);
    for want in 1u64..=3 {
        expect_counter(&mut cluster, &root, want, Duration::from_secs(15));
    }
    for c in &mut cluster.children {
        c.kill().expect("a replica must be killed");
        c.wait().expect("a killed replica must be reaped");
    }
    // A crash in the middle of a write leaves a partial record at the end of the log: a length with
    // no body. Recovery must cut it off and keep every complete record.
    for id in 0..3 {
        let log = root.join(format!("replica-{id}/log"));
        let mut f = std::fs::OpenOptions::new().append(true).open(&log).expect("the log must exist");
        f.write_all(&[200, 0, 0, 0, 0, 0, 0, 0, 7, 7]).expect("the torn record must be written");
    }
    let bin = root.join("replica");
    cluster.children = (0..3).map(|id| start_replica(&bin, id, &root)).collect();
    expect_counter(&mut cluster, &root, 4, Duration::from_secs(20));
}

#[test]
fn two_replicas_the_first_commits_alone_and_the_second_refuses() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) = start_cluster("tie2", &[7341, 7342]);
    expect_counter(&mut cluster, &root, 1, Duration::from_secs(30));
    // Replica 1 is gone: replica 0 is exactly half of two and holds the first replica, so it commits.
    kill_replica(&mut cluster, 1);
    expect_counter(&mut cluster, &root, 2, Duration::from_secs(40));
    restart_replica(&mut cluster, &root, 1);
    expect_counter(&mut cluster, &root, 3, Duration::from_secs(40));
    // Replica 0 is gone: replica 1 is exactly half of two without replica 0, so it must not commit.
    kill_replica(&mut cluster, 0);
    let refused = ask_counter(Duration::from_secs(5));
    assert!(refused.is_none(), "replica 1 alone must not commit, but it answered {refused:?}\n{}", replica_logs(&mut cluster, &root));
    // After healing, the answers continue. An uncommitted request left on replica 1 may commit now,
    // so the next answer is 4 or 5; what must hold is that answers never skip or repeat.
    restart_replica(&mut cluster, &root, 0);
    let first = ask_counter(Duration::from_secs(40)).and_then(|s| s.parse::<u64>().ok());
    assert!(matches!(first, Some(4) | Some(5)), "after healing the counter must answer 4 or 5, got {first:?}\n{}", replica_logs(&mut cluster, &root));
    expect_counter(&mut cluster, &root, first.unwrap() + 1, Duration::from_secs(30));
}

#[test]
fn four_replicas_the_half_with_the_first_commits_and_the_other_half_refuses() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) = start_cluster("tie4", &[7351, 7352, 7353, 7354]);
    expect_counter(&mut cluster, &root, 1, Duration::from_secs(40));
    // Replicas 2 and 3 are gone: {0, 1} is exactly half and holds replica 0, so it commits.
    kill_replica(&mut cluster, 2);
    kill_replica(&mut cluster, 3);
    expect_counter(&mut cluster, &root, 2, Duration::from_secs(40));
    restart_replica(&mut cluster, &root, 2);
    restart_replica(&mut cluster, &root, 3);
    expect_counter(&mut cluster, &root, 3, Duration::from_secs(40));
    // Replicas 0 and 1 are gone: {2, 3} is exactly half without replica 0, so it must not commit.
    kill_replica(&mut cluster, 0);
    kill_replica(&mut cluster, 1);
    let refused = ask_counter(Duration::from_secs(5));
    assert!(refused.is_none(), "replicas 2 and 3 must not commit, but they answered {refused:?}\n{}", replica_logs(&mut cluster, &root));
    restart_replica(&mut cluster, &root, 0);
    restart_replica(&mut cluster, &root, 1);
    let first = ask_counter(Duration::from_secs(40)).and_then(|s| s.parse::<u64>().ok());
    assert!(matches!(first, Some(4) | Some(5)), "after healing the counter must answer 4 or 5, got {first:?}\n{}", replica_logs(&mut cluster, &root));
    expect_counter(&mut cluster, &root, first.unwrap() + 1, Duration::from_secs(30));
}

#[test]
fn replicas_named_in_the_hosts_file_resolve_at_run_time() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // "localhost" is answered by /etc/hosts, not by a DNS server: the runtime must look it up.
    let list: Vec<String> = ["localhost:7371", "localhost:7372", "localhost:7373"].iter().map(|s| s.to_string()).collect();
    let (mut cluster, root) = start_cluster_list("dns", &list);
    for want in 1u64..=3 {
        expect_counter(&mut cluster, &root, want, Duration::from_secs(30));
    }
}

/// Sends one line to the client port of the leader and returns its reply, retrying the connection
/// until the deadline (a failover may still be in progress).
fn ask_line(port: u16, line: &str, deadline: Duration) -> Option<String> {
    let started = Instant::now();
    loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(mut s) => {
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                s.write_all(format!("{line}\n").as_bytes()).ok()?;
                let mut reply = String::new();
                s.read_to_string(&mut reply).ok()?;
                return Some(reply.trim().to_string());
            }
            Err(_) if started.elapsed() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    }
}

/// The index of the replica that listens on `port` right now (the leader, for the client port).
/// Read from /proc: the socket's inode in the listening table, then the process that holds it.
fn listening_replica(cluster: &Cluster, port: u16) -> Option<usize> {
    let table = std::fs::read_to_string("/proc/net/tcp").ok()?;
    let want = format!(":{port:04X}");
    let inode = table.lines().skip(1).find_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() > 9 && f[1].ends_with(&want) && f[3] == "0A" { Some(f[9].to_string()) } else { None }
    })?;
    let holds = format!("socket:[{inode}]");
    cluster.children.iter().position(|c| {
        std::fs::read_dir(format!("/proc/{}/fd", c.id()))
            .map(|fds| fds.flatten().any(|fd| std::fs::read_link(fd.path()).map(|l| l.to_string_lossy() == holds).unwrap_or(false)))
            .unwrap_or(false)
    })
}

/// The key-value port the example listens on, when it is the leader.
const KV_PORT: u16 = 9200;

#[test]
fn key_value_survives_the_leader_kill() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let list: Vec<String> = ["127.0.0.1:7401", "127.0.0.1:7402", "127.0.0.1:7403"].iter().map(|s| s.to_string()).collect();
    let (mut cluster, root) = start_example_cluster("key_value", "kv", &list);
    let set = ask_line(KV_PORT, "set colour blue", Duration::from_secs(40));
    assert_eq!(set.as_deref(), Some("OK"), "set must be answered OK\n{}", replica_logs(&mut cluster, &root));
    let got = ask_line(KV_PORT, "get colour", Duration::from_secs(20));
    assert_eq!(got.as_deref(), Some("blue"), "get must answer the value\n{}", replica_logs(&mut cluster, &root));
    // Kill the replica that answers on the client port: the leader, whichever it is.
    let leader = listening_replica(&cluster, KV_PORT).expect("a leader must listen on the client port");
    kill_replica(&mut cluster, leader);
    let after = ask_line(KV_PORT, "get colour", Duration::from_secs(40));
    assert_eq!(after.as_deref(), Some("blue"), "the value must survive the kill of the leader\n{}", replica_logs(&mut cluster, &root));
    let next = ask_line(KV_PORT, "set shape round", Duration::from_secs(20));
    assert_eq!(next.as_deref(), Some("OK"), "a set after failover must be answered OK\n{}", replica_logs(&mut cluster, &root));
    assert_eq!(ask_line(KV_PORT, "get shape", Duration::from_secs(20)).as_deref(), Some("round"));
}

/// Waits for a child to exit on its own and returns its status, or fails at the deadline.
fn wait_for_exit(child: &mut Child, deadline: Duration) -> std::process::ExitStatus {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("waiting on a child must work") {
            return status;
        }
        if started.elapsed() >= deadline {
            kill_tree(child);
            panic!("the replica must exit by itself within {}s", deadline.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The byte offset of every complete record of a log file, read from the length prefixes.
fn record_starts(bytes: &[u8]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= bytes.len() {
        let mut len = [0u8; 8];
        len.copy_from_slice(&bytes[pos..pos + 8]);
        let body = u64::from_le_bytes(len) as usize;
        if body == 0 || pos + 8 + body > bytes.len() {
            break;
        }
        starts.push(pos);
        pos += 8 + body;
    }
    starts
}

#[test]
fn a_corrupted_record_is_cut_off_at_recovery() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) = start_cluster("corrupt", &[7361, 7362, 7363]);
    for want in 1u64..=3 {
        expect_counter(&mut cluster, &root, want, Duration::from_secs(30));
    }
    for id in 0..3 {
        kill_replica(&mut cluster, id);
    }
    // One flipped byte in the last record, inside its kind word: the record is complete and its
    // length is right, so only a checksum can tell it is wrong.
    let log = root.join("replica-0/log");
    let mut bytes = std::fs::read(&log).expect("the log must exist");
    let starts = record_starts(&bytes);
    let last = *starts.last().expect("the log must hold records");
    bytes[last + 8] ^= 0xff;
    std::fs::write(&log, &bytes).unwrap();
    restart_replica(&mut cluster, &root, 0);
    std::thread::sleep(Duration::from_millis(1500));
    kill_replica(&mut cluster, 0);
    let after = std::fs::metadata(&log).unwrap().len() as usize;
    assert_eq!(after, last, "recovery must cut the corrupted record and everything after it");
}

#[test]
fn a_replica_refuses_a_state_directory_of_another_program_or_cluster() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let list: Vec<String> = [7391, 7392, 7393].iter().map(|p| format!("127.0.0.1:{p}")).collect();
    let (mut cluster, root) = start_cluster_list("identity", &list);
    expect_counter(&mut cluster, &root, 1, Duration::from_secs(30));
    for id in 0..3 {
        kill_replica(&mut cluster, id);
    }
    // The same directories with another program: the binary differs.
    let other = build_example("key_value", &root.join("other"), &list);
    let mut c = start_replica(&other, 0, &root);
    let status = wait_for_exit(&mut c, Duration::from_secs(20));
    assert_eq!(status.code(), Some(81), "a replica of another program must refuse the directory");
    // The same program with another replica list.
    let moved: Vec<String> = [7391, 7392, 7394].iter().map(|p| format!("127.0.0.1:{p}")).collect();
    let moved_bin = build_example("counter", &root.join("moved"), &moved);
    let mut c = start_replica(&moved_bin, 0, &root);
    let status = wait_for_exit(&mut c, Duration::from_secs(20));
    assert_eq!(status.code(), Some(81), "a replica with another replica list must refuse the directory");
}

/// Starts a replica under strace, so the test can read every write it makes to a socket.
fn start_replica_traced(bin: &Path, id: usize, root: &Path) -> Child {
    let dir = root.join(format!("replica-{id}"));
    std::fs::create_dir_all(&dir).unwrap();
    let log = std::fs::File::create(root.join(format!("replica-{id}.log"))).unwrap();
    let err = log.try_clone().unwrap();
    Command::new("strace")
        .args(["-f", "-e", "trace=sendto,write", "-s", "32", "-o"])
        .arg(root.join(format!("trace-{id}.txt")))
        .arg(bin)
        .env("SOND_REPLICA_ID", id.to_string())
        .env("SOND_REPLICA_DIR", &dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("strace must start: install strace on the test machine")
}

#[test]
fn only_the_leader_writes_the_client_reply() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let ports = [7411, 7412, 7413];
    let list: Vec<String> = ports.iter().map(|p| format!("127.0.0.1:{p}")).collect();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("replicated-run-suppress");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let bin = build_example("counter", &root.join("replica"), &list);
    let mut cluster = Cluster { children: (0..3).map(|id| start_replica_traced(&bin, id, &root)).collect() };
    expect_counter(&mut cluster, &root, 1, Duration::from_secs(40));
    // The client reply is the sendto of exactly nine bytes: the eight digits and a newline. The same
    // bytes also travel inside the replicated log (APPEND frames carry them to the followers), so the
    // match is on the whole call: a frame starts with its binary length, never with the digits.
    let mut writers = Vec::new();
    for id in 0..3 {
        let trace = std::fs::read_to_string(root.join(format!("trace-{id}.txt"))).unwrap_or_default();
        if trace.contains("\"00000001\\n\", 9,") {
            writers.push(id);
        }
    }
    assert_eq!(writers.len(), 1, "exactly the leader must write the reply; the replicas that wrote it: {writers:?}");
}

// ---- time, randomness and file reads (RFC-0018 section 7) ------------------------------------

/// Builds a program written into the cluster's directory, with `--replicas` for the given ports.
/// `@DIR@` in a source is replaced by that directory, so a program can name its files.
fn start_source_cluster(tag: &str, files: &[(&str, &str)], raft_ports: &[u16]) -> (Cluster, PathBuf) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("replicated-run-{tag}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    for (name, text) in files {
        std::fs::write(root.join(name), text.replace("@DIR@", &root.to_string_lossy())).unwrap();
    }
    let list: Vec<String> = raft_ports.iter().map(|p| format!("127.0.0.1:{p}")).collect();
    let bin = root.join("replica");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sondc"));
    cmd.arg(root.join(files[0].0)).arg(format!("--replicas={}", list.join(","))).arg("-o").arg(&bin);
    let status = run_with_deadline(cmd, BUILD_DEADLINE, "sondc --replicas");
    assert!(status.success(), "sondc --replicas must build {}", files[0].0);
    let children = (0..list.len()).map(|id| start_replica(&bin, id, &root)).collect();
    (Cluster { children }, root)
}

/// The client port of the inputs program.
const FACTS_PORT: u16 = 9400;

/// `stamp` reads the wall clock, 64 random bits and the file `fact.txt` through the interceptors and
/// keeps them in replicated state; `show` answers what was kept. The answer is the three values in
/// hexadecimal, then the bytes of the file.
const FACTS: &str = r#"
let FACTS_PORT = 9400

let mut stamp_time = 0
let mut stamp_random = 0
let mut stamp_len = 0

// The byte of `b` at `i`, or 0 outside it; a write outside `b` is dropped.
fn at(b: u8[], i: i64) -> i64 {
    if i < 0 || i >= b.len { return 0 }
    b[i]
}

fn put(b: u8[], i: i64, v: i64) {
    if i >= 0 && i < b.len { b[i] = v }
}

fn hex(rep: u8[], p: i64, v: i64) -> i64 {
    for k in 0..16 {
        let d = (v >>> (60 - 4 * k)) & 15
        if d < 10 { put(rep, p + k, 48 + d) } else { put(rep, p + k, 87 + d) }
    }
    put(rep, p + 16, 32)
    p + 17
}

fn answer(rep: u8[], fb: u8[]) -> i64 {
    let mut p = hex(rep, 0, stamp_time)
    p = hex(rep, p, stamp_random)
    p = hex(rep, p, stamp_len)
    let mut k = 0
    for k < stamp_len && k < 32 {
        put(rep, p, at(fb, k))
        p = p + 1
        k = k + 1
    }
    put(rep, p, 10)
    p + 1
}

fn serve_one(l: i64, req: u8[], rep: u8[], fb: u8[]) {
    let c = rep_accept(l)
    if c < 0 { return }
    let n = rep_read(c, req, req.len)
    if n > 0 {
        // "stamp" reads the three inputs; "show" (and anything else) only answers.
        if at(req, 0) == 115 && at(req, 1) == 116 {
            stamp_time = rep_time_ns()
            stamp_random = rep_random()
            stamp_len = rep_read_file("@DIR@/fact.txt", fb, fb.len)
        }
        rep_write(c, rep, answer(rep, fb))
    }
    rep_close(c)
}

fn main() -> i64 {
    let l = rep_listen(FACTS_PORT)
    let req = rep_bytes(4096)
    let rep = rep_bytes(128)
    let fb = rep_bytes(64)
    for {
        serve_one(l, req, rep, fb)
    }
    0
}
"#;

fn wall_ns() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64
}

/// The three hexadecimal fields and the file bytes of an answer of the inputs program.
fn facts(answer: &str) -> (u64, u64, i64, String) {
    let f: Vec<&str> = answer.splitn(4, ' ').collect();
    assert_eq!(f.len(), 4, "an answer has four fields, got {answer:?}");
    let h = |s: &str| u64::from_str_radix(s, 16).unwrap_or_else(|_| panic!("`{s}` must be hexadecimal in {answer:?}"));
    (h(f[0]), h(f[1]), h(f[2]) as i64, f[3].to_string())
}

#[test]
fn time_randomness_and_file_reads_are_logged_by_the_leader_and_replayed() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) = start_source_cluster("inputs", &[("facts.snd", FACTS)], &[7421, 7422, 7423]);
    std::fs::write(root.join("fact.txt"), "first").unwrap();
    let before = wall_ns();
    let first = ask_line(FACTS_PORT, "stamp", Duration::from_secs(40));
    let after = wall_ns();
    let first = first.unwrap_or_else(|| panic!("stamp must be answered\n{}", replica_logs(&mut cluster, &root)));
    let (t, r, len, text) = facts(&first);
    assert!(t >= before && t <= after, "the time must be the leader's wall clock at the stamp: {t} not in {before}..{after}");
    assert_eq!((len, text.as_str()), (5, "first"), "the file must be read whole");
    // The file changes and the leader dies. The new leader replays the stamp from the log: the same
    // time, the same random bits, and the bytes the old leader read, not the file as it is now.
    std::fs::write(root.join("fact.txt"), "second").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let leader = listening_replica(&cluster, FACTS_PORT).expect("a leader must listen on the client port");
    kill_replica(&mut cluster, leader);
    let shown = ask_line(FACTS_PORT, "show", Duration::from_secs(40));
    assert_eq!(shown.as_deref(), Some(first.as_str()), "a replayed stamp must give the logged values\n{}", replica_logs(&mut cluster, &root));
    // A new stamp reads afresh: a later time, new random bits, the file as it is now.
    let again = ask_line(FACTS_PORT, "stamp", Duration::from_secs(20)).expect("a second stamp must be answered");
    let (t2, r2, len2, text2) = facts(&again);
    assert!(t2 > t, "the second stamp must read the clock again");
    assert_ne!(r2, r, "the second stamp must draw new random bits");
    assert_eq!((len2, text2.as_str()), (6, "second"));
}

// ---- transactions in replicated mode (RFC-0022 section 7.7) ---------------------------------

/// The client port of the ledger program.
const LEDGER_PORT: u16 = 9300;

/// A ledger: `add D` adds the digit D to a balance held in a database, in a transaction, and answers
/// the new balance; `get` answers the balance the replicated state holds. The database is the file
/// driver of `FAKEDB`.
const LEDGER: &str = r#"
include "any/db/tx.snd"
include "any/db/tx_log.snd"
include "fakedb.snd"

use Tx
use TxLog

let LEDGER_PORT = 9300

let mut total = 0

fn bput(b: u8[], i: i64, v: i64) {
    if i >= 0 && i < b.len { b[i] = v }
}

fn bget(b: u8[], i: i64) -> i64 {
    if i < 0 || i >= b.len { return 0 }
    b[i]
}

fn digits(rep: u8[], v0: i64) -> i64 {
    let mut v = v0
    for k in 0..8 {
        bput(rep, 7 - k, 48 + v % 10)
        v = v / 10
    }
    bput(rep, 8, 10)
    9
}

fn committed(o: TxOutcome) -> i64 {
    match o {
        Committed => 1,
        RolledBack(c) => 0,
        Exhausted => 0,
        Failed(c) => 0
    }
}

fn add(amount: i64) -> TxOutcome {
    transaction tx in 1 {
        let args: i64[1]
        let got: i64[1]
        tx_query(tx, "select balance from ledger", args, got)
        let next = got[0] + amount
        args[0] = next
        tx_exec(tx, "update ledger set balance = $1", args)
        after commit {
            total = next
        }
    }
}

fn serve_one(l: i64, req: u8[], rep: u8[]) {
    let c = rep_accept(l)
    if c < 0 { return }
    let n = rep_read(c, req, req.len)
    if n > 0 {
        let mut len = 0
        if bget(req, 0) == 97 {
            if committed(add(bget(req, 4) - 48)) == 1 { len = digits(rep, total) }
        }
        if bget(req, 0) == 103 { len = digits(rep, total) }
        if len > 0 { rep_write(c, rep, len) }
    }
    rep_close(c)
}

fn main() -> i64 {
    let l = rep_listen(LEDGER_PORT)
    let req = rep_bytes(4096)
    let rep = rep_bytes(16)
    for {
        serve_one(l, req, rep)
    }
    0
}
"#;

/// A database for the test, in one file of 4096 words: word 0 is the balance, word 1 the number of
/// `sond_tx_log` rows, and row r takes the 128 words from 8 + 128 r (its id, its length or -1 for an
/// id that never committed, its words). A transaction works on a copy of the file and its commit
/// replaces the file (a temporary file, fsync, rename). The commit dies on purpose, once, when the
/// file `crash-before-commit` or `crash-after-commit` exists: the leader is lost at that point.
/// `tx_log_resolve` gives no answer (TX_LOG_UNANSWERED), once, when the file `resolve-unanswered`
/// exists.
const FAKEDB: &str = r#"
unsafe

let mut FDB: i64[4096]

// The word of `s` at `i`, or 0 outside it; a write outside `s` is dropped.
fn wget(s: i64[], i: i64) -> i64 {
    if i < 0 || i >= s.len { return 0 }
    s[i]
}

fn wput(s: i64[], i: i64, v: i64) {
    if i >= 0 && i < s.len { s[i] = v }
}

fn fdb_path() -> string { "@DIR@/db" }
fn fdb_tmp() -> string { "@DIR@/db.tmp" }
fn fdb_before() -> string { "@DIR@/crash-before-commit" }
fn fdb_after() -> string { "@DIR@/crash-after-commit" }
fn fdb_unanswered() -> string { "@DIR@/resolve-unanswered" }

fn fdb_load() {
    for i in 0..4096 {
        FDB[i] = 0
    }
    let path = fdb_path()
    let fd = unsafe { syscall(2, path.utf8, 0, 0) }
    if fd >= 0 {
        unsafe {
            syscall(0, fd, FDB, 32768)
            syscall(3, fd)
        }
    }
}

fn fdb_save() {
    let tmp = fdb_tmp()
    let path = fdb_path()
    unsafe {
        let fd = syscall(2, tmp.utf8, 577, 420)
        syscall(1, fd, FDB, 32768)
        syscall(74, fd)
        syscall(3, fd)
        syscall(82, tmp.utf8, path.utf8)
    }
}

// Dies once when the marker file exists: the marker is removed first.
fn fdb_crash_if(marker: string) {
    unsafe {
        let fd = syscall(2, marker.utf8, 0, 0)
        if fd >= 0 {
            syscall(3, fd)
            syscall(87, marker.utf8)
            syscall(60, 9)
        }
    }
}

// 1 once when the marker file exists: the marker is removed.
fn fdb_take(marker: string) -> i64 {
    unsafe {
        let fd = syscall(2, marker.utf8, 0, 0)
        if fd >= 0 {
            syscall(3, fd)
            syscall(87, marker.utf8)
        }
        if fd >= 0 { 1 } else { 0 }
    }
}

impl Tx for host {
    fn tx_begin(conn: i64, isolation: i64) -> i64 {
        fdb_load()
        1
    }
    fn tx_commit(tx: i64) -> i64 {
        fdb_crash_if(fdb_before())
        fdb_save()
        fdb_crash_if(fdb_after())
        0
    }
    fn tx_rollback(tx: i64) -> i64 { 0 }
    fn tx_savepoint(tx: i64, name: string) -> i64 { 0 }
    fn tx_release(tx: i64, name: string) -> i64 { 0 }
    fn tx_rollback_to(tx: i64, name: string) -> i64 { 0 }
    fn tx_lock_row(tx: i64, sql: string, key: i64, mode: i64) -> i64 { key }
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
    fn tx_exec(tx: i64, sql: string, args: i64[]) -> i64 {
        FDB[0] = wget(args, 0)
        0
    }
    fn tx_query(tx: i64, sql: string, args: i64[], out: i64[]) -> i64 {
        wput(out, 0, FDB[0])
        0
    }
    fn tx_sleep_ms(ms: i64) -> i64 { 0 }
}

impl TxLog for host {
    fn tx_log_record(tx: i64, id: i64, tape: i64[], n: i64) -> i64 {
        let w: i64[] = FDB[0:4096]
        let r = FDB[1]
        if r >= 31 || n > 126 { return 1 }
        let b = 8 + r * 128
        wput(w, b, id)
        wput(w, b + 1, n)
        for k in 0..n {
            wput(w, b + 2 + k, wget(tape, k))
        }
        FDB[1] = r + 1
        0
    }
    fn tx_log_resolve(conn: i64, id: i64, tape: i64[]) -> i64 {
        // The database gives no answer, once, when the marker exists.
        if fdb_take(fdb_unanswered()) == 1 { return 0 - 2 }
        fdb_load()
        let w: i64[] = FDB[0:4096]
        for r in 0..FDB[1] {
            let b = 8 + r * 128
            if wget(w, b) == id {
                let n = wget(w, b + 1)
                for k in 0..n {
                    wput(tape, k, wget(w, b + 2 + k))
                }
                return n
            }
        }
        let r = FDB[1]
        let b = 8 + r * 128
        wput(w, b, id)
        wput(w, b + 1, 0 - 1)
        FDB[1] = r + 1
        fdb_save()
        0 - 1
    }
}
"#;

/// The balance in the database file, as the test reads it from outside the cluster.
fn db_balance(root: &Path) -> i64 {
    let bytes = std::fs::read(root.join("db")).expect("the database file must exist");
    i64::from_le_bytes(bytes[0..8].try_into().unwrap())
}

/// The ids recorded in the database's `sond_tx_log`, with the length of each (-1: never committed).
fn db_log_rows(root: &Path) -> Vec<(i64, i64)> {
    let bytes = std::fs::read(root.join("db")).expect("the database file must exist");
    let w = |i: usize| i64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    (0..w(1) as usize).map(|r| (w(8 + r * 128), w(8 + r * 128 + 1))).collect()
}

fn expect_ledger(cluster: &mut Cluster, root: &Path, line: &str, want: u64, deadline: Duration) {
    let got = ask_line(LEDGER_PORT, line, deadline).and_then(|s| s.parse::<u64>().ok());
    if got != Some(want) {
        panic!("`{line}` must answer {want}, got {got:?}\n{}", replica_logs(cluster, root));
    }
}

/// Makes the leader die inside its next commit (the marker names where), sends `add D`, and returns
/// the index of the replica that died.
fn add_and_lose_the_leader(cluster: &mut Cluster, root: &Path, marker: &str, line: &str) -> usize {
    let leader = listening_replica(cluster, LEDGER_PORT).expect("a leader must listen on the client port");
    std::fs::write(root.join(marker), "").unwrap();
    let lost = ask_line(LEDGER_PORT, line, Duration::from_secs(10));
    let status = wait_for_exit(&mut cluster.children[leader], Duration::from_secs(20));
    assert_eq!(status.code(), Some(9), "the leader must die in its commit, answered {lost:?}\n{}", replica_logs(cluster, root));
    assert!(!root.join(marker).exists(), "the marker must have been taken by the commit");
    leader
}

#[test]
fn a_transaction_runs_once_on_the_leader_and_replays_on_the_followers() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) =
        start_source_cluster("ledger", &[("ledger.snd", LEDGER), ("fakedb.snd", FAKEDB)], &[7431, 7432, 7433]);
    expect_ledger(&mut cluster, &root, "add 5", 5, Duration::from_secs(40));
    expect_ledger(&mut cluster, &root, "add 3", 8, Duration::from_secs(20));
    assert_eq!(db_balance(&root), 8, "the database must hold every committed transaction once");
    assert_eq!(db_log_rows(&root).len(), 2, "each commit must record its id in sond_tx_log");
    // A follower that becomes leader computes the balance from the log, without the database.
    let leader = listening_replica(&cluster, LEDGER_PORT).expect("a leader must listen on the client port");
    kill_replica(&mut cluster, leader);
    expect_ledger(&mut cluster, &root, "get", 8, Duration::from_secs(40));
    assert_eq!(db_balance(&root), 8, "a replay must not touch the database");
}

#[test]
fn killing_the_leader_between_commit_and_log_append_resolves_the_outcome() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) =
        start_source_cluster("ledger-commit", &[("ledger.snd", LEDGER), ("fakedb.snd", FAKEDB)], &[7441, 7442, 7443]);
    expect_ledger(&mut cluster, &root, "add 5", 5, Duration::from_secs(40));
    // The commit reaches the database and the leader dies before the outcome reaches the log. The
    // new leader finds the transaction's id in sond_tx_log: it committed, so it is not run again.
    let dead = add_and_lose_the_leader(&mut cluster, &root, "crash-after-commit", "add 7");
    assert_eq!(db_balance(&root), 12, "the commit of the lost leader is in the database");
    expect_ledger(&mut cluster, &root, "get", 12, Duration::from_secs(40));
    assert_eq!(db_balance(&root), 12, "the new leader must not run the committed transaction again");
    restart_replica(&mut cluster, &root, dead);
    expect_ledger(&mut cluster, &root, "add 1", 13, Duration::from_secs(20));
    assert_eq!(db_balance(&root), 13);
}

#[test]
fn killing_the_leader_before_its_commit_runs_the_transaction_again() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) =
        start_source_cluster("ledger-begin", &[("ledger.snd", LEDGER), ("fakedb.snd", FAKEDB)], &[7451, 7452, 7453]);
    expect_ledger(&mut cluster, &root, "add 5", 5, Duration::from_secs(40));
    // The leader dies inside the transaction, before COMMIT: the database never saw it. The new
    // leader finds no committed id, records that the id never committed, and runs the transaction
    // again under a new id.
    add_and_lose_the_leader(&mut cluster, &root, "crash-before-commit", "add 7");
    assert_eq!(db_balance(&root), 5, "nothing of the lost transaction is in the database");
    expect_ledger(&mut cluster, &root, "get", 12, Duration::from_secs(40));
    assert_eq!(db_balance(&root), 12, "the new leader must run the transaction exactly once");
    let rows = db_log_rows(&root);
    assert!(rows.iter().any(|&(_, len)| len == -1), "the lost id must be recorded as never committed: {rows:?}");
    assert_eq!(rows.iter().filter(|&&(_, len)| len >= 0).count(), 2, "two commits, two records: {rows:?}");
}

#[test]
fn a_database_that_gives_no_answer_is_asked_again() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut cluster, root) =
        start_source_cluster("ledger-unanswered", &[("ledger.snd", LEDGER), ("fakedb.snd", FAKEDB)], &[7461, 7462, 7463]);
    expect_ledger(&mut cluster, &root, "add 5", 5, Duration::from_secs(40));
    // The commit reaches the database and the leader dies before the outcome reaches the log. The
    // new leader's first question gets no answer: taking that for "never committed" would run the
    // committed transaction again.
    std::fs::write(root.join("resolve-unanswered"), "").unwrap();
    add_and_lose_the_leader(&mut cluster, &root, "crash-after-commit", "add 7");
    expect_ledger(&mut cluster, &root, "get", 12, Duration::from_secs(40));
    assert!(!root.join("resolve-unanswered").exists(), "the new leader must have asked the database");
    assert_eq!(db_balance(&root), 12, "an unanswered question must not run the committed transaction again");
    let rows = db_log_rows(&root);
    assert!(rows.iter().all(|&(_, len)| len >= 0), "no id may be recorded as never committed: {rows:?}");
}

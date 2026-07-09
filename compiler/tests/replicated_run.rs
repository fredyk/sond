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

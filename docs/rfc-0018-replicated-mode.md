# RFC-0018: Replicated mode

Status: **draft, MVP in progress** (steps 1 to 5 done, and the interceptors of time, randomness and file reads with the transactions of RFC-0022 section 7.7; what is still not yet is marked below). Every item below is marked **[implemented]** or **[not yet]**.
An item is implemented only when a test in the repository runs it. Anything marked not yet is a
design commitment, not a feature.

## 1. The idea

A whole program is built for replication with almost no source change:

```
sondc app.snd --replicas a.local:7000,b.local:7000,c.local:7000 -o app
```

The same binary runs on every replica. Sond does not replicate memory. It replicates the
**inputs**: every nondeterministic value the program receives (an accepted connection, bytes read,
the time, random numbers, a file read) goes through a Raft log. The leader executes the program. A
value reaches the program only after a quorum holds it in its log. A follower runs the same program
fed from the log, with its outputs suppressed. When the leader dies, a follower is elected and
continues with the same in-memory state, and clients reconnect.

Status: **[implemented, steps 1 to 5]** (leader election: `killing_the_leader_keeps_the_counter`; persistence: `restarting_every_replica_keeps_the_counter`; the key-value example: `key_value_survives_the_leader_kill`). The compiler rules in section 4 are implemented, and so are the
binary wiring (`--replicas` appends the runtime) and the `rep_*` interceptors for accept, read,
write and close, with an elected leader (section 3). Tested by `compiler/tests/replicated_run.rs`:
the counter answers 1, 2, 3 through the leader; the tie-break is tested for N = 2 and N = 4
(section 3). The time, randomness and file-read interceptors (section 7) **[implemented]**.

## 2. Replica list and name resolution

- `--replicas host:port,...` takes DNS names or dotted addresses. The compiler checks only the
  syntax: a non-empty host, and a port from 1 to 65535. Implemented in `compiler/src/replicated.rs`
  (`parse_replica_list`), tested in `compiler/tests/replicated_mode.rs`. **[implemented]**
- Names are **resolved when the program runs**, never at compile time, and again on every
  reconnect, because addresses can change. **[implemented]** A name is looked up on every connect
  attempt (`rep_connect`), so a name is resolved again on each reconnect. The re-resolution after a
  change of the file is **[not yet]** tested: the tests use `localhost`, which does not change.
- Resolution honours `/etc/hosts`. **[implemented]** (`rep_hosts_lookup`, tested by
  `replicas_named_in_the_hosts_file_resolve_at_run_time`). The DNS client in
  `lib/x86_64/linux/dns.snd` is **not** consulted: a name that is not in `/etc/hosts` is never
  resolved. **[not yet]** (DNS servers)

## 3. Quorum: any N >= 1

A quorum for both leader election and log commit is a set of replicas that is:

- more than half of the cluster, **or**
- exactly half, **if the set includes the first replica in the `--replicas` list**.

Any two quorums intersect: two majorities always do, a majority and a tie-breaker half always do
(their sizes sum to more than N), and two tie-breaker halves both contain the first replica. So a
split cannot commit on both sides. **[implemented in the quorum rule; the tests check the outcome, not every split]**

Consequences:

- The quorum test is written (`rep_quorum` in the runtime: more than half, or exactly half including
  replica 0), and the MVP commits with it. **[implemented]** A leader commits on each tick, so a
  leader alone in a two-replica cluster commits too.
- **N = 1**: the single replica is a majority.
- **N = 2**: the set {first} is a tie-breaker half and forms a quorum, so the first replica keeps
  writing when the second is lost. Losing the first replica stops writes: {second} is not a quorum.
  Nothing diverges. **[implemented]** (`two_replicas_the_first_commits_alone_and_the_second_refuses`)
- **N = 3**: the ordinary majority of 2.
- **N = 4**: a set of 2 that holds the first replica is a quorum. The other half of 2 refuses
  writes.

Test plan for N = 2 and N = 4: the tie-breaker side keeps committing, the other side refuses
writes, and after healing the counter goes on. **[implemented]** for N = 2 and N = 4 (the two tie-break
tests). **[not yet]**: the test checks that the answers continue and do not skip or repeat; it does
not compare the replicas' log files byte by byte.

A data-less witness (a voter that stores only the vote and the term, and no log) would let an
even cluster keep a majority without a second full copy. It is future work. **[not yet]**

## 4. The `unreplicated` modifier and the no-flow rule

```sond
let mut replicated = 0             // replicated state, identical on every replica
unreplicated let mut x = 0         // local to each replica
```

The compiler refuses any flow from an unreplicated value into replicated state. **[implemented]**
(`compiler/src/replicated.rs`, rule 3; tests in `compiler/tests/replicated_mode.rs`).

Rejected:

```sond
if x > 100 { replicated = 0 }           // a write steered by an unreplicated condition
let y = x + 1
replicated = y                           // through a local
replicated = store_it(x)                 // through a call whose callee writes replicated state
```

Accepted:

```sond
x = replicated + 1                       // replicated into unreplicated is fine
```

Limits of this rule, all conservative:

- Taint is tracked **by name**. A local that shares a name with an unreplicated variable is treated
  as unreplicated. This can refuse a valid program; it cannot accept an invalid one.
- A call through a method or a computed callee is treated as possibly reaching every function.
- The rule covers early exits (`return`, `break`, `continue`) under an unreplicated condition. A
  `for` loop whose condition is unreplicated and whose body exits is not yet covered. **[not yet]**

## 5. Compile-time refusals in replicated mode

- **spawn, par and fork** are refused with a message that names the function. The MVP runs
  single-threaded programs. **[implemented]**
- **Raw input and output** reachable from `main` are refused as **not intercepted**: `syscall`,
  `print`, `print_int`, `print_char`, `write`, `serial_print`. A program reaches the outside world
  only through `rep_*` interceptors in the trusted runtime. The rule follows calls by name, so a
  library function that reaches a syscall is refused too. **[implemented]** The rule also follows
  the functions of every port provider the program `use`s (RFC-0014): a provider is ordinary code
  that reaches the kernel. **[implemented]** (`a_port_provider_that_reaches_a_syscall_is_not_intercepted`).
  The one exception is the `Tx` driver of RFC-0022, whose calls the runtime intercepts (section 7).
  The `rep_*` interceptors (`rep_listen`, `rep_accept`, `rep_read`, `rep_write`, `rep_close`,
  `rep_buf`) **[implemented, step 1]**, and `rep_time_ns`, `rep_random`, `rep_read_file`
  **[implemented]**; a program's buffers come from `rep_buf` or `rep_bytes`, since a typed array is
  not an i64 address.
- Without `--replicas`, nothing in this section applies. **[implemented]** The driver
  (`compiler/src/main.rs`) runs `check_replicated_with_trusted`, strips `unreplicated` and appends
  the runtime only when `--replicas` is given.

## 6. On-disk state: `meta` and `log`  **[implemented, step 3, except the items marked not yet]**

Each replica keeps a directory, `SOND_REPLICA_DIR` (default `./replica-<id>/`):

- **`meta`**: current term and `voted_for`. **[implemented]** It is written atomically: write a
  temporary file, fsync it, rename it over `meta`, fsync the directory. This happens **before** any
  vote is answered, so a restarted replica cannot vote twice in one term. A vote is never cleared
  within its own term. **[implemented]** The cluster identity (a hash of the replica list and a hash
  of the program's own binary, `/proc/self/exe`) is in `meta`: a replica whose identity differs
  exits with code 81 instead of starting. Tested by `a_replica_refuses_a_state_directory_of_another_program_or_cluster`.
- **`log`**: append-only records. **[implemented]** Each record is written and fsynced before the
  replica acknowledges it, so an acknowledged entry survives a crash. Records carry a length, the
  entry's kind, term, value and data, and a checksum. **[implemented]** The checksum covers the
  kind, term, value, length and data. **[not yet]**: batching of fsyncs (each record is fsynced
  on its own).
- **Recovery**: **[implemented]** on start the log is read, every complete record is loaded, and
  the first record whose length runs past the end of the file is a torn tail: it and everything
  after it are truncated. The program is then replayed from the log, and the followers suppress
  outputs (**[implemented]**, tested by `only_the_leader_writes_the_client_reply`: the client reply is
  written by exactly one replica, the leader, as seen under strace). Tested by `a_torn_tail_in_the_log_is_discarded_on_restart` and by
  `restarting_every_replica_keeps_the_counter` (SIGKILL of all three, then restart). The
  checksum decides the cut: a record whose checksum does not match is cut off with everything after
  it. **[implemented]** Tested by `a_corrupted_record_is_cut_off_at_recovery`.

The log grows without bound. There are no snapshots in the MVP. **[not yet]**

## 7. Input interception and replay  **[implemented]**

Every nondeterministic input is intercepted: accepted connections, reads, time, randomness, file
reads. The leader appends each input to the log, waits for a quorum, then delivers it. A replayed
log gives the same values in the same order.

- Accepted connections and socket reads: **[implemented]** (`rep_accept`, `rep_read`, with
  `rep_write` and `rep_close` for the outputs; the trusted list is `TRUSTED_RUNTIME` in
  `compiler/src/replicated.rs`). Replay from the log is tested by
  `restarting_every_replica_keeps_the_counter` and `killing_the_leader_keeps_the_counter`.
- Time, randomness and file reads: **[implemented]**, with one interceptor each:
  - `rep_time_ns() -> i64`: the wall clock (`CLOCK_REALTIME`) in nanoseconds since 1970;
  - `rep_random() -> i64`: 64 bits from the kernel's `getrandom`;
  - `rep_read_file(path: string, buf: u8[], cap: i64) -> i64`: the file from its start, at most
    `cap` bytes and at most 64 KiB, into `buf`; the byte count, or a negative error.

  The leader makes the real call and appends its result to the log (entry kinds 5, 6 and 7; a file
  read carries its bytes). The value reaches the program once a quorum holds it, and a replica that
  replays the log gets the logged value: the same time, the same bits, the bytes the file held when
  the leader read it. Tested by `time_randomness_and_file_reads_are_logged_by_the_leader_and_replayed`
  in `compiler/tests/replicated_run.rs`: the file changes and the leader is killed, and the new
  leader answers with the logged time, bits and bytes; a new read after that reads afresh. A program
  that reaches the clock, randomness or a file through a syscall is still refused by section 5.
- Database transactions (RFC-0022 section 7.7): **[implemented]**. A program built with
  `--replicas` that uses `Tx` gets `compiler/src/replicated_tx_runtime.snd`: the driver's functions
  are renamed with the prefix `rep_drv_`, and the program's `tx_*` calls reach the runtime. Each
  attempt is two log entries, `TXBEGIN` (committed before the leader touches the database; its term
  and index are the attempt's id) and `TXEND` (every driver result of the attempt, in order, with
  the rows its queries read). The leader records the id and those results in `sond_tx_log` through
  the `TxLog` port (`lib/any/db/tx_log.snd`) inside the attempt, before COMMIT. Followers replay the
  attempt from `TXEND` without the database. A leader that finds a `TXBEGIN` with no `TXEND` asks
  the database (`tx_log_resolve`): a committed id gives its record back and is not run again; an id
  that never committed is recorded as such, so a late commit of it fails, and the attempt runs
  again under a new id; a database that gives no answer is asked again. A program with `use Tx`
  and without `use TxLog` is refused. Tested by
  `a_transaction_runs_once_on_the_leader_and_replays_on_the_followers`,
  `killing_the_leader_between_commit_and_log_append_resolves_the_outcome`,
  `killing_the_leader_before_its_commit_runs_the_transaction_again` and
  `a_database_that_gives_no_answer_is_asked_again`, with a database driver kept in one file by the
  test. The PostgreSQL provider of `TxLog` is `lib/any/db/postgres/tx_log.snd` **[implemented]**,
  tested against a server by `lib/any/db/postgres/tx_log_pg_test.snd`.
- Appends are batched by size: an APPEND frame carries entries while their bytes fit the
  receiver's buffer, so a file read of 64 KiB never breaks the stream. **[implemented]**

## 8. Limits

- **Latency**: every input waits for a majority acknowledgement and an fsync. Throughput and latency
  are bounded by the slowest quorum member. **[not yet measured]**
- **Client connections drop on failover.** A client reconnects to the new leader. **[not yet]**
- **External side effects may repeat or be lost at failover.** A write sent to the outside world
  before a crash can be sent again by the new leader, or not sent. This is a property of the design,
  not a bug to fix. **[not yet]** Database writes made through a replicated transaction are the
  exception: they happen exactly once (section 7). **[implemented]**
- **The database connection is the program's.** The `conn` of `transaction tx in conn` is a value
  the program gives; opening a connection to a real server is the driver's business and is not
  intercepted yet (`pgx_connect` of the PostgreSQL driver is refused as a raw syscall), so a
  replicated program cannot reach PostgreSQL yet. **[not yet]**
- **Threads need lock-order replication.** Single-threaded programs only in the MVP. **[future]**
- **Binary upgrades need a state handover.** A new binary cannot read the old log's state without a
  migration. **[future]**
- **The log is unbounded** until snapshots exist. **[future]**
- **Witness replicas** (section 3). **[future]**

## 9. Examples and tests

- `examples/host/replicated/counter.snd`: the counter server. **[implemented, step 1]** Tested by
  `compiler/tests/replicated_run.rs` (three replicas on localhost, a client through the leader).
- `examples/host/replicated/key_value.snd`: the key-value server (`set`, `get`, `served`), with the
  `unreplicated` request metric `served`. **[implemented, step 5]** Tested by
  `key_value_survives_the_leader_kill`, which kills whichever replica listens on the client port.
- `examples/host/replicated/demo.sh`: three replicas, a write, the kill of the leader, and the read
  back. **[implemented, step 5]** Run in CI; its output is in the run's log.
- Current tests: `compiler/tests/replicated_mode.rs`, run in CI with `ci/replicated-tests.sh`.
  **[implemented]**

## Current state

One table decides what is implemented: steps 1 to 5 (leader election with tie-break, persistence,
input interception) are implemented and run by tests. Section 7 keeps its
`[not yet]` for the parts it names that no test runs. RFC-0019 section 6 depends on identical
inputs across replicas, which holds only for what section 7 lists as implemented.

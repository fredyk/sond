# RFC-0021: A container engine in Sond that serves the Docker Engine API

| Field       | Value |
|-------------|-------|
| RFC         | 0021 |
| Status      | Phase 0 in progress: API server skeleton, conformance harness and CI probe exist; 4 are red: 2 compiler repros and the 2 tests that wait for them (section 9.2) |
| Date        | 2026-12-12 |
| Authors     | Jhon Magdalena Vila |
| Motivation  | Run containers from Sond programs and from the stock `docker` and `podman` clients without dockerd, containerd or podman on the host: an engine whose API server, lifecycle, image store and registry client are Sond |
| Related     | RFC-0010 (concurrency), RFC-0011 (effects, capabilities), RFC-0003 §5 (`unsafe`), RFC-0017 (TLS client), `docs/docker-client.md`, `docs/podman-client.md` |

## 1. Goals and non-goals

Goals:

1. A daemon, `sond-engine`, that serves the Docker Engine API on a unix socket, so that
   `lib/any/cloud/docker.snd`, the Podman client's Docker-compatible calls, the real `docker` CLI
   (`DOCKER_HOST=unix:///run/sond-engine.sock`) and, later, `podman --remote` talk to it unchanged.
2. The engine owns the container lifecycle (create, start, stop, kill, wait, remove, inspect, list),
   logs, exec, the image store (pull from a registry, list, inspect, remove), volumes and networks.
3. Process execution goes through a `Runtime` interface. The v1 backend is an OCI runtime binary
   (runc, or crun when present) driven with an OCI bundle the engine writes.
4. Every phase is accepted by tests that run in CI: the Sond Docker client against the
   engine, and the real docker CLI when it can be installed in the test container.

Non-goals for v1:

- Writing our own namespace, mount and cgroup runtime. runc does it (see section 2).
- containerd. Its API is gRPC (protobuf over HTTP/2), which Sond does not have. It is a later
  backend (Phase 7), behind the same `Runtime` interface.
- A TCP listener, TLS on the API socket, Docker contexts over ssh.
- `docker build` (BuildKit's API is gRPC as well), swarm, plugins, `docker stats` streaming,
  checkpoint/restore, live restore (containers outliving an engine restart).
- AppArmor and SELinux profiles. seccomp is in scope (runc applies the profile the engine writes).
- Windows containers, any architecture other than x86_64 in v1.

## 2. Decision: an OCI runtime backend in v1, containerd later

Three ways to execute a container were weighed:

| backend | what the engine must build | blocker |
|---|---|---|
| own runtime | clone/unshare of six namespaces, pivot_root, the mount table, cgroup v2 writes, capabilities, seccomp BPF, a console pty, a parent/child sync protocol | months of security-critical code; the CI test container cannot even unshare (§9) |
| containerd | protobuf codec, HTTP/2 client, gRPC client, the containerd API (containers, tasks, content, snapshots, leases, events) | Sond has no HTTP/2 and no gRPC |
| **OCI runtime (runc/crun)** | an OCI bundle (`config.json` + rootfs) and process spawning of `runc create/start/kill/delete/state/exec` | none: the bundle is JSON (json.snd) and spawning exists (fork block + execve) |

The engine therefore writes bundles and drives runc. The API server, lifecycle, store and registry
client stay ours, so swapping runc for containerd or for an own runtime later changes only the
backend file.

## 3. Architecture

```
 docker CLI / docker.snd / podman            unix socket, mode 0600 (no TCP)
              │  HTTP/1.1, Docker Engine API v1.46 (+ /libpod later)
              ▼
 ┌──────────────────────────── sond-engine ────────────────────────────┐
 │ server.snd   accept loop, request read with deadline, one thread     │
 │              per connection (phase 1+), hijack/upgrade for attach    │
 │ api.snd      routing, version prefix and checks, JSON bodies, errors │
 │ lifecycle    container table, state machine, names, ids, persistence │
 │ store        content-addressed blobs, image configs, unpacked layers │
 │ registry     distribution API v2 client: token auth, manifests, blobs│
 │ bundle       Docker create request + image config → OCI config.json │
 │ runtime      port Runtime { create start kill delete state exec }   │
 │   └ runc.snd v1: spawn `runc ...`, pid files, console socket          │
 │ io           log files (json-file), exec/attach pipes, demux frames  │
 │ network      none/host in v1; bridge + veth + NAT later (netlink)    │
 └──────────────────────────────────────────────────────────────────────┘
```

### 3.1 API server

- `lib/any/cloud/engine/api.snd`: bytes in, bytes out. Parses a request (method, path, query,
  `/vX.Y` prefix, Content-Length body), answers with Docker's headers (`Api-Version`,
  `Docker-Experimental`, `Ostype`, `Server`) and Docker's error body `{"message": ...}`.
- `lib/any/cloud/engine/server.snd`: the unix socket (mode 0600 via umask before bind, a stale
  socket file replaced), SO_RCVTIMEO of 5 s per connection, one request per connection with
  `Connection: close` in phase 0.
- Phase 1 moves each connection to a `spawn` thread (RFC-0010 §7b gives every thread its own arena,
  so allocation in a handler is safe). A blocking call (`/wait`, `logs?follow=1`, attach) then holds
  its thread only. Shared state (the container table) is behind one lock in the lifecycle module.
- Streaming responses (pull progress, logs follow, events) need a chunked writer on the server
  side; the reader already exists in `http1-client.snd`.
- Keep-alive (several requests on one connection) comes with threads; the Go client of the docker
  CLI copes with `Connection: close`.

### 3.2 Container lifecycle

States: `created → running → exited` (plus `paused`, `restarting`, `dead` later), as Docker reports
them in `State.Status`. Ids are 64 hex characters from getrandom; names are unique and unprefixed.
Each container is a directory `/var/lib/sond-engine/containers/<id>/` with `config.v2.json` (our
record), `bundle/config.json`, the rootfs mount point and `<id>-json.log`. The engine is the
child subreaper (`PR_SET_CHILD_SUBREAPER`) of what runc starts, so it reaps exits and records the
exit code; `/wait` blocks on that record. Containers do not survive an engine restart in v1: on start
the engine marks every container it finds as exited and runs `runc delete --force` on stale ones.

### 3.3 Runtime layer

```
port Runtime {
    fn create(id, bundle, stdio) -> pid      // runc create --bundle B --pid-file P [--console-socket S] ID
    fn start(id) -> err                       // runc start ID
    fn kill(id, signal) -> err                // runc kill ID SIG
    fn delete(id, force) -> err               // runc delete [--force] ID
    fn state(id) -> *RuntimeState             // runc state ID (JSON)
    fn exec(id, process_json, stdio) -> pid   // runc exec --process P [--detach] ID
}
```

- runc is found at a configured path, else `runc` then `crun` in PATH; `/info.Runtimes` reports it.
- Non-TTY stdio: the engine creates pipes and passes them as fds 0/1/2 of `runc create`
  ("pass-through" mode); a reader thread per stream writes the json-file log and feeds attached
  clients.
- TTY: `--console-socket` hands the pty master back over a unix socket with SCM_RIGHTS; the engine
  needs `recvmsg` with a control message (work item W9).
- Rootless: `runc --rootless true` with a user namespace in config.json, run by an unprivileged
  engine; it needs subuid/subgid mappings (newuidmap) and, for networking, slirp4netns or pasta.

### 3.4 OCI bundle generation (replaces raw clone/unshare/pivot_root/cgroup work)

From the Docker create request plus the image config, the engine writes `config.json` (OCI runtime
spec 1.2, the version the Debian runc reports):

| Docker field | OCI field |
|---|---|
| `Cmd`, `Entrypoint` (merged with image `Entrypoint`/`Cmd` by Docker's rules) | `process.args` |
| `Env` (merged over image `Env`), `PATH` default | `process.env` |
| `WorkingDir` (else image `WorkingDir`, else `/`) | `process.cwd` |
| `User` (`uid[:gid]`, or a name looked up in the rootfs `/etc/passwd` and `/etc/group`) | `process.user` |
| `Tty`, `OpenStdin` | `process.terminal`, console socket |
| `HostConfig.Binds`, `Mounts`, volumes | `mounts` (bind, rbind, ro) |
| `HostConfig.Memory`, `MemorySwap`, `NanoCpus` (→ quota/period 100000), `CpuShares`, `PidsLimit`, `CpusetCpus` | `linux.resources` (runc writes the cgroup v2 files) |
| `HostConfig.NetworkMode` none / host / bridge | `linux.namespaces` network: new, absent, or a path to a netns the engine made |
| `Hostname`, `Domainname` | `hostname`, uts namespace |
| `ReadonlyRootfs`, `Privileged`, `CapAdd`, `CapDrop` | `root.readonly`, `process.capabilities` (Docker's 14 default caps) |
| `SecurityOpt seccomp` (default profile) | `linux.seccomp` (Docker's default profile as data) |

Plus Docker's fixed parts: `/proc`, `/dev` tmpfs, `/dev/pts`, `/dev/shm`, `/dev/mqueue`, `/sys`
read-only, masked and read-only paths, and the engine-written `/etc/hosts`, `/etc/hostname`,
`/etc/resolv.conf` bind mounts. The mapping is pure (JSON in, JSON out) and is tested byte for byte.

### 3.5 Root filesystem and image store

- Blobs: `/var/lib/sond-engine/blobs/sha256/<hex>`, written to a temporary name, verified with
  `sha256_stream` while streaming, renamed into place. A digest mismatch deletes the file.
- Images: manifest (Docker schema2 or OCI; an index is resolved to `linux/amd64`), config, and the
  ordered layer list; tags in `repositories.json`.
- Layers are unpacked into `layers/<chainid>/` by our own tar reader, with OCI whiteouts (`.wh.x`
  deletes, `.wh..wh..opq` makes a directory opaque).
- Container rootfs, two drivers: `vfs` (copy the layer chain into the container's dir: no mount
  needed, works without CAP_SYS_ADMIN, slow and large) first; `overlay` (mount syscall with
  lowerdir chain, upperdir, workdir) once the mount wrappers exist. An existing Sond PID 1 that drives
  `SYS_mount` is the model for those wrappers.

### 3.6 Registry client

Distribution API v2: `GET /v2/` → 401 with `WWW-Authenticate: Bearer realm=...,service=...,scope=...`
→ token from the realm → `GET /v2/<name>/manifests/<ref>` with the Accept list of manifest media
types → `GET /v2/<name>/blobs/<digest>`, following 307 redirects to a CDN host. Docker Hub names are
normalized (`alpine` → `registry-1.docker.io/library/alpine:latest`). Credentials later (config.json
auths). Over TLS 1.3 (`lib/any/tls`), with x509 chain verification against the system roots.

### 3.7 Networking

v1: `none` and `host`. `bridge` (Docker's default) needs a bridge device, a veth pair per container
moved into the container's netns, addresses, routes and NAT for published ports. That is netlink
(RTM_NEWLINK, RTM_NEWADDR, RTM_NEWROUTE) and nftables (netlink as well), or a userland port proxy.
Until then a create with the default network mode is accepted as `host` only when the engine is
started with that explicit option, else refused with a clear message.

### 3.8 exec, attach, logs

- Logs: json-file driver (one JSON object per line: `log`, `stream`, `time`), served as the 8-byte
  multiplexed frames that `docker_demux` reads, or raw for a TTY container.
- Exec: `POST /containers/{id}/exec` stores the spec; `POST /exec/{id}/start` runs `runc exec` with
  pipes and streams frames; `GET /exec/{id}/json` reports `ExitCode`.
- Attach and interactive exec use the HTTP upgrade (`Connection: Upgrade`, `Upgrade: tcp`, answer
  `101 UPGRADED`) after which the connection is a raw bidirectional stream.

## 4. Endpoints, in order

Advertised API version: **1.46** (`ApiVersion`, `Api-Version` header); minimum **1.24**
(`MinAPIVersion`). 1.46 is the version the Sond Docker client is written against. A request prefixed
`/vX.Y` above 1.46 or below 1.24 gets Docker's own 400 message. The docker CLI reads `API-Version`
from `/_ping` and lowers its own version to it (verified against the real CLI only where §9
says so).

| phase | endpoints |
|---|---|
| 0 | `GET/HEAD /_ping`, `GET /version`, `GET /info`, `GET /containers/json` (empty) |
| 1 | `POST /containers/create`, `GET /containers/json` (real), `GET /containers/{id}/json`, `DELETE /containers/{id}`, names and ids, persistence; no execution (create only) |
| 2 | `POST /containers/{id}/start`, `/stop`, `/kill`, `/wait`, `GET /containers/{id}/logs` with the runc backend on a local image dir |
| 3 | `GET /images/json`, `POST /images/create` (pull), `GET /images/{name}/json`, `DELETE /images/{name}`, registry client |
| 4 | `POST /containers/{id}/exec`, `POST /exec/{id}/start`, `GET /exec/{id}/json`, attach (upgrade) |
| 5 | `GET/POST/DELETE /volumes`, `GET/POST/DELETE /networks` (none, host, then bridge) |
| 6 | libpod: `/libpod/_ping`, `/libpod/info`, `/libpod/version`, `/libpod/containers/{id}/healthcheck`, `/libpod/pods/create|json|{id}/start|stop`, `/libpod/generate/kube`, `/libpod/play/kube` (the calls the Podman client makes) |
| 7 | containerd backend (W12) |

## 5. Rootful and rootless

- Rootful (v1 default): the engine runs as root, socket `/run/sond-engine.sock` mode 0600 owned by
  root, state in `/var/lib/sond-engine`.
- Rootless (phase 5+): the engine runs as a user, socket `$XDG_RUNTIME_DIR/sond-engine.sock`, state
  in `~/.local/share/sond-engine`, runc with `--rootless true`, a user namespace mapping from
  `/etc/subuid`, vfs or fuse-overlayfs/kernel userns overlay for the rootfs, pasta or slirp4netns for
  the network.

## 6. Security model

- The socket is root-equivalent: whoever can connect can run a privileged container with the host
  root bind-mounted. Mode 0600, owned by the engine's user, created under umask 0177 so there is no
  window where it is wider. No group access in v1. No TCP listener, no flag to add one in v1.
- Request limits: 5 s receive timeout per connection, 16 MiB + 64 KiB per request, 400 on a cut or
  malformed request.
- Untrusted input: registry manifests and configs are parsed with `json_strict.snd`; every blob is
  verified against its digest before use; tar extraction refuses absolute paths, `..` components,
  and links that escape the layer directory; device nodes are skipped in rootless mode.
- Container defaults follow Docker: 14 capabilities, the default seccomp profile, masked paths,
  `no_new_privileges` when asked.

## 7. What Sond is missing: work items

Estimates are engineering days, including tests; they are estimates.

| # | item | needed by | exists today | estimate |
|---|---|---|---|---|
| W1 | Typed port of the server pieces still on raw integers: `http-api.snd` (router, query), `env.snd`, `channel.snd`, `poll.snd` | phase 1 | untyped versions | 3 |
| W2 | Threads per connection with `spawn`, a mutex for the container table, shutdown | phase 1 | RFC-0010 spawn/par, per-thread arenas, `channel.snd` | 3 |
| W3 | Process spawning with pipes, fd passing to the child, pid files, non-blocking reap, subreaper, signals | phase 2 | fork block + execve (`proc.snd run`), `capture.snd` | 4 |
| W4 | OCI bundle generator (Docker create + image config → config.json), default mounts, caps, seccomp profile as data | phase 2 | `json.snd` | 5 |
| W5 | tar reader (ustar, pax, GNU long names) with whiteouts and path-escape checks | phase 3 | none | 4 |
| W6 | gzip / inflate (RFC 1951/1952) streaming decoder | phase 3 | none | 5 |
| W7 | zstd decoder (OCI `+zstd` layers) | phase 3 (optional) | none | 8 |
| W8 | sha256 streaming digest on typed slices | phase 3 | `crypto/hash/sha256_stream.snd` (untyped addresses, needs the typed migration) | 1 |
| W9 | `recvmsg`/`sendmsg` with SCM_RIGHTS (console socket) and a pty pair | phase 4 | none | 2 |
| W10 | HTTPS client for registries: TLS 1.3 + x509 verification on typed pointers, redirects, Bearer token flow | phase 3 | `lib/any/tls`, `x509`, `https-client.snd` (untyped), `dns.snd` | 6 |
| W11 | Mount syscall wrappers (bind, overlay, tmpfs, umount2) and an overlay driver | phase 3+ | `SYS_mount` use in an existing Sond PID 1 | 2 |
| W12 | containerd backend: protobuf codec (2–3 weeks incl. a .proto-driven generator), HTTP/2 client over a unix socket with HPACK and flow control (3–4 weeks), gRPC framing and trailers (1 week), the containerd services (3–4 weeks) | phase 7 | none | 50 |
| W13 | Netlink (links, veth, bridge, addresses, routes) and nftables NAT, or a userland port proxy | phase 5 | none | 8 |
| W14 | HTTP upgrade (hijack) on the server, raw duplex stream, chunked writer | phase 4 | chunked reader only | 3 |
| W15 | `unsafe` files for raw syscalls (RFC-0003 §5, RFC-0011): the engine's raw `syscall` sites (socket, bind, umask, setsockopt, uname, mount, recvmsg) move to files declared `unsafe` once the compiler has that declaration | when it lands | warning only today | 1 |

Not needed in v1 thanks to runc: clone/unshare of namespaces, pivot_root, cgroup v2 writes,
capability sets, seccomp BPF compilation, an own init (runc execs the process; `--init` would use
`tini` or a Sond init later).

## 8. Fork policy

- The engine never calls `syscall(SYS_fork)` or `SYS_clone` itself; concurrency is `spawn`/`par`
  threads (RFC-0010).
- Starting runc is a process: it uses the `fork(...) { execve }` block (`lib/x86_64/linux/proc.snd`
  already does), which the compiler accepts with its warning naming spawn or par, and which is
  refused while a thread may run in that function. Process starts therefore live in one module,
  called from a thread that has no live spawn of its own, and that module is the first file to be
  declared `unsafe` (W15).
- Raw namespace syscalls (`clone` with CLONE_NEW*, `unshare`, `setns`, `pivot_root`) do not exist in
  the engine in v1: runc does them. An own runtime, if it ever comes, keeps them in `unsafe` files of
  its own.

## 9. Verification in CI

All of this ran in CI, in an unprivileged `debian:trixie` test container. Raw output is quoted.

### 9.1 What the test container allows (ci/engine-probe.sh)

```
Linux 6.x x86_64 GNU/Linux
uid=0(root) gid=0(root) groups=0(root)
CapEff:	00000000a80425fb
NoNewPrivs:	0
Seccomp:	2
Seccomp_filters:	2
/proc/sys/user/max_user_namespaces: 2147483647
uid_map:          uid 0 in a user namespace
$ stat -fc %T /sys/fs/cgroup                 cgroup2fs
cgroup.controllers: cpuset cpu io memory hugetlb pids rdma misc     subtree_control: (empty)
cgroup on /sys/fs/cgroup type cgroup2 (ro,nosuid,nodev,noexec,relatime)
$ mkdir /sys/fs/cgroup/sond-probe            Read-only file system
$ unshare --user --map-root-user id          unshare failed: Operation not permitted
$ unshare --pid --fork --mount-proc ...      unshare failed: Operation not permitted
$ unshare --mount ...                        unshare failed: Operation not permitted
$ unshare --net ...                          unshare failed: Operation not permitted
$ unshare --uts --ipc --cgroup ...           unshare failed: Operation not permitted
$ mount -t overlay ...                       mount: /run/sp/m: permission denied.
/dev/fuse, /dev/net/tun: No such file or directory
runc, crun, youki: none installed; /var/run/docker.sock, containerd.sock: absent
$ apt-get install runc busybox-static        runc version 1.1.15+ds1, spec: 1.2.0, libseccomp: 2.6.0
$ runc run (root, default spec)
  level=fatal msg="nsexec-1[3504]: failed to unshare remaining namespaces (except cgroupns): Operation not permitted"
  level=error msg="runc run failed: unable to start container process: can't get final child's PID from pipe: EOF"
$ runc --rootless true run (unprivileged user)
  level=fatal msg="nsexec-1[3545]: failed to unshare user namespace: Operation not permitted"
  level=error msg="runc run failed: unable to start container process: can't get final child's PID from pipe: EOF"
```

Reading of that output: the test container is a default, unprivileged Docker container: seccomp in
filter mode (Docker's default profile, which refuses `unshare` and `clone` with namespace flags
without CAP_SYS_ADMIN), CapEff `a80425fb` (Docker's default set, no CAP_SYS_ADMIN), cgroup v2
mounted read-only. So in the test container as it is launched today:

- user, pid, mount, net, uts, ipc and cgroup namespaces: NOT available (unshare EPERM);
- cgroup v2: present (all controllers listed at the root), NOT writable;
- overlayfs mounts: NOT available;
- runc: not preinstalled; installed from Debian it cannot start a container, as root or rootless.

Not verified: whether CI can launch the test image with `--privileged` or a seccomp/apparmor
exception. Container-running phases (2 and later) need one of those in CI; that is a change to the
CI setup, not to this repository.

### 9.2 Phase 0 tests

With the regalloc frame-spill fix and the desugar fix, and the two accept-error tests in
server_test, CI run:
`ENGINE CONFORMANCE green=10 red=4`. PASS: the spill repro, read_request_crash_repro (20 tests),
server_test (9 tests, coverage 24/28 = 85%), the engine build, listen, socket mode 0600, and the real
docker-cli 29.10.1 `docker version`, `docker info`, `docker ps`, `docker ps -a` against the engine.
FAIL: api_test (19 tests, 1 failed: NCPU) and ci/engine-conformance.snd (7 tests, 1 failed: NCPU);
both wait for `global_const_slice_end_repro_test.snd` (cgroup.snd does not compile), which is red
together with `syscall_result_stack_view_repro_test.snd`; both are compiler repros.

Earlier runs, kept for the record:

Runs of `ci/engine-conformance.sh` in CI:

| file | before the struct-return change | after it |
|---|---|---|
| `lib/any/cloud/engine/api_test.snd` | FAIL (part of 38 `ok` lines across the run) | FAIL (8 `ok` lines across the run) |
| `lib/any/cloud/engine/server_test.snd` | FAIL | FAIL |
| `engine/sond-engine.snd` builds | PASS | PASS |
| engine listens, socket mode 0600 | PASS, PASS | FAIL (no socket file) |
| `ci/engine-conformance.snd` | FAIL | FAIL |
| `docker version/info/ps` (docker-cli 29.10.1) | FAIL | not reached |
| summary line | `green=3 red=10` | `green=1 red=13` |

The round trip's SIGSEGV is a compiler bug, reduced to
`lib/any/stack_array_spill_overlap_repro_test.snd` and the unit test
`the_callee_saved_spills_go_below_a_frame_reserved_page_by_page` (regalloc_tests.rs), both red in
CI. A frame larger than a page is reserved as `subq $4096` /
probe store / `subq $rest`; `regalloc::allocate` takes the first `subq` as the whole frame and puts
the callee-saved spills below 4096 only, inside the frame. In engine_read_request (frame 0x1048) the
spills sit at -0x1008..-0x1020 and `buf: u8[4096]` at -0x1048..-0x48 (`ci/engine-frame.sh`); the
request's bytes 48..55 ("url/8.14") come back in the caller's r13, the value gdb showed. The Sond
repro returns `0x05050505050505c7` = 4 x 0x4141414141414141 + 195: four caller registers hold the
array's bytes. Not fixed here (compiler work).

After the struct-return change the engine code regresses (table above, one run each). `lib/any/early_return_then_if_value_repro_test.snd`
is a probe for it: in its single run, "one early return not taken, then the tail value" gave no
verdict within the 300 s test timeout, and api_test stopped at its first test the same way. One
sample; not yet a confirmed repro.

## 10. Phases and their test criteria

| phase | done when (all in CI) |
|---|---|
| 0 | `api_test.snd` and `server_test.snd` green; the engine binary builds; it listens with mode 0600; `ci/engine-conformance.snd` (Docker client) green against the engine process; `docker version`, `docker info`, `docker ps` exit 0 against it when docker-cli installs |
| 1 | create/list/inspect/remove through `docker.snd` and `docker create`/`docker ps -a`/`docker rm`; state survives an engine restart |
| 2 | the `ci/docker-e2e.snd` test "a container runs a command to completion" passes against the engine with a busybox rootfs from disk; needs namespaces in CI (§9.1) |
| 3 | `docker pull alpine:3.20` against the engine; digests verified; a corrupted blob is refused |
| 4 | the e2e exec test passes; `docker exec`, `docker logs`, `docker run --rm alpine echo` |
| 5 | volumes and networks endpoints; a bridge container reaches a published port |
| 6 | the Podman client's libpod calls against the engine; `podman --remote info` |
| 7 | the same e2e suite green with the containerd backend |

## 11. Conformance

- `ci/engine-conformance.sh` builds the engine, starts it as its own process on
  `/run/sond-engine-ci/engine.sock` (a fresh 0700 directory in the throwaway test container) and runs
  `ci/engine-conformance.snd`, which calls the Sond Docker client exactly as `ci/docker-e2e.snd` calls
  a real dockerd. The fake Engine of `docker_test.snd` stays for the client's unit tests: it scripts
  replies the engine will never give (canned images, a pull error), so it is not replaced; the engine
  is held to the e2e assertions instead, and each phase moves more of `docker-e2e.snd` into the
  conformance file.
- The real docker CLI (Debian `docker-cli`) is installed in the test container when available and
  pointed at the engine with `DOCKER_HOST`; each command's exit status counts.
- The engine runs as a separate process, never forked from a test: the docker client's own fork
  tests wait for a compiler bug reduced in `lib/any/cloud/docker_request_reply_repro_test.snd`.

## Current state

Phase 0 is accepted by green tests (section 10), and section 9.2 records red ones, so the status
above says "in progress". The acceptance line of phase 1, "state survives an engine restart", reads
"the container table is readable after a restart, every container reported as exited": live restore
stays a non-goal (section 1 and 3.2). Namespace-dependent acceptance tests need a CI container that allows
namespaces, which the default test container does not (section 9.1); goal 4 is read that way.

## Note: the memory API these plans use

Where this RFC writes `peek8`/`poke8` or `int_from_ptr`, read the dereference forms of RFC-0026
(`*p`, `*(addr as *u8) = v`, in a file declared `unsafe`, RFC-0025) and `heap_alloc_ret_addr` of
RFC-0028. `peekN`/`pokeN` are removed (E2505); the plans keep their steps unchanged.

# Docker Engine client (`lib/any/cloud/docker.snd`)

A Sond client for the Docker Engine API, over the daemon's unix socket (`/var/run/docker.sock`)
or an IPv4 TCP host. Include it with `include "any/cloud/docker.snd"`.

## Layers

| file | what it does |
|---|---|
| `lib/x86_64/linux/unix-socket.snd` | a client stream to a unix socket path or an IPv4 peer, returning `fd` |
| `lib/any/cloud/http1-client.snd` | the HTTP/1.1 request bytes, and response decoding (Content-Length, chunked) |
| `lib/any/json.snd` | parses replies and encodes request bodies |
| `lib/any/cloud/docker.snd` | the Engine API calls |

Each call opens one connection, sends the request with `Connection: close`, reads the response to
the end of the stream and decodes it.

## Connecting

```sond
let c = docker_connect_default()          // /var/run/docker.sock
let c = docker_connect_unix("/run/x.sock")
let c = docker_connect_tcp(0x7f000001, 2375)   // 127.0.0.1:2375, IPv4 literal as a big-endian u32
```

## Results

Every call returns a `*DockerResult` with `status`, `err`, `body` and `message`. Test it with
`docker_ok(r)`, which is 1 when `err` is 0 and the status is 2xx.

| `err` | meaning |
|---|---|
| 0 | no transport or protocol error |
| `-errno` | the transport failed (`-2` no socket, `-111` refused, ...) |
| `-1000` and below | the HTTP response was malformed; `-1001` no header end, `-1002` bad status line, `-1003` bad chunk, `-1004` truncated body, `-1005` bad Content-Length |
| `-1100` | an error line arrived in a 200 stream (a pull that failed); `message` has the daemon's text |
| `-1200` | a multiplexed log or exec stream is cut short |

When the daemon answers an error status, `message` is Docker's own `"message"` field, for example
`No such image: nope` on a 404.

## Daemon

```sond
docker_ping(c)
docker_version(c)
docker_info(c)                               // NCPU, MemTotal, Containers, OSType, ...
```

## Images

```sond
docker_images(c)
docker_image_pull(c, "alpine", "3.20")
docker_image_remove(c, "alpine:3.20")
```

## Containers

```sond
let spec = docker_spec_new("alpine:3.20")
docker_spec_cmd(spec, "echo")
docker_spec_cmd(spec, "hi")
docker_spec_env(spec, "A=1")
docker_spec_publish(spec, 80, 8080)          // container 80/tcp on host 8080
docker_spec_bind(spec, "/host/data:/data")
docker_spec_memory(spec, 268435456)          // bytes, 0 = no limit
docker_spec_nano_cpus(spec, 500000000)       // 1e9 is one core, 0 = no limit
docker_spec_pids(spec, 100)                  // 0 = no limit

let made = docker_container_create(c, spec, "name")
let id = docker_json_string(made.body, "Id")
docker_container_start(c, id)
let w = docker_container_wait(c, id)
let code = docker_json_int(w.body, "StatusCode", -1)
let g = docker_logs(c, id, 0)                // g.stdout, g.stderr: demultiplexed
docker_container_stop(c, id, 10)
docker_container_kill(c, id, "SIGTERM")
docker_container_remove(c, id, 1)
docker_containers(c, 1)                      // all = 1 includes stopped containers
docker_container_inspect(c, id)
```

`docker_spec_body(spec)` returns the create body for inspection.

## Exec

```sond
let cmd = docker_spec_new("")
docker_spec_cmd(cmd, "echo")
docker_spec_cmd(cmd, "x")
let e = docker_exec(c, id, cmd)              // e.stdout, e.stderr, e.exit_code
```

The spec's image is not used; only its command list is.

## Demultiplexing

`docker_demux(raw, out, errb)` splits an 8-byte-framed stream (kind, three zero bytes, big-endian
size) into stdout and stderr. A container with a TTY has no frames: `docker_logs(c, id, 1)` takes the
whole body as stdout.

## Not supported

- Names and ids are not URL-encoded; use plain names.
- No streaming: the whole response is read before the call returns. `docker_logs` on a container
  that never exits waits for the daemon to close the stream (use `follow=false`, the default here).
- No TLS (`https`), no Docker auth headers, no `docker build`, no hijacked attach.
- Strings are NUL-terminated `string` values; byte buffers are `*Bytes`.

## Migration status (typed pointer rules)

`DockerSpec` and `DockerClient` are `*Struct` handles. JSON nodes are `*JNode`. The byte-level
inputs are `u8[]` slices and `string` values, never integer addresses.

Known test status:

- `lib/any/json_test.snd`: 37 of 37 pass.
- `lib/any/json_strict_test.snd`: 14 of 14 pass.
- `lib/any/span_test.snd`: 9 of 9 pass.
- `lib/any/cloud/http1-client_test.snd`: 10 of 10 pass.
- `lib/any/cloud/docker_test.snd`: compiles; 7 of 18 pass. The 11 failing tests need the fake
  server's reply, which does not reach the client: a forked child that reads the request through
  a helper returning `*Bytes` gets 0 bytes. The repro is
  `lib/any/cloud/docker_request_reply_repro_test.snd`.
- `ci/docker-e2e.snd`: compiles; its 4 tests fail at runtime where no dockerd socket exists. CI
  runs it only when the socket exists.

Still to migrate, as part of the wider lib migration: `lib/any/pkg/get.snd` and its dependencies
(`crypto/sha256`, `p256`, `p384`, `poly1305`, `tls`, `x509`, `asn1`, `net`, `io`), which still pass
integer addresses where `*Bytes` or slices are declared.

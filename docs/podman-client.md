# Podman client (`lib/any/cloud/podman*.snd`)

A Sond client for Podman's native API (libpod) and for Podman's Docker-compatible API, over a unix
socket. Podman serves the Docker Engine API on the same socket, so the container, image, volume and
network calls are NOT rewritten: they go through `lib/any/cloud/docker.snd` with a client connected
to the Podman socket. Only what differs from Docker lives in the Podman files.

## What is reused (not copied)

| file | reused for |
|---|---|
| `lib/any/cloud/docker.snd` | `DockerClient`, `DockerResult`, `docker_ok`, `docker_send` (the one request path), `docker_target`, every container, image and exec call, `docker_json_string`/`docker_json_int`, `docker_spec_*` |
| `lib/any/cloud/http1-client.snd` | request bytes and response decoding (through docker_send) |
| `lib/any/json.snd` | encodes request bodies and parses replies |
| `lib/x86_64/linux/unix-socket.snd` | the unix socket connect, extended with `unix_connect_u8` (a path given as a `u8[]` slice) |
| `lib/x86_64/linux/bytes.snd` | `*Bytes` paths and bodies |
| `lib/x86_64/linux/env.snd` | `env_get` for CONTAINER_HOST and XDG_RUNTIME_DIR |

## Files

| file | responsibility |
|---|---|
| `lib/any/cloud/podman-socket.snd` | socket discovery: explicit path, CONTAINER_HOST, rootless, rootful |
| `lib/any/cloud/podman-libpod.snd` | libpod paths and bodies for pods, kube, system and healthcheck |
| `lib/any/cloud/podman.snd` | the calls: pods, `generate kube`, `play kube`, info, version, healthcheck run |
| `lib/any/cloud/podman-socket_test.snd` | discovery, no server |
| `lib/any/cloud/podman-libpod_test.snd` | request targets and bodies, JSON result parsing, no server |
| `lib/any/cloud/podman_test.snd` | calls against a fake Podman in a fork (blocked, see below) |
| `ci/podman-e2e.sh`, `ci/podman-e2e.snd` | the CI check: unit tests always, the end-to-end test only when a podman socket exists |

## Socket discovery

Order, first candidate that is set wins (no existence check: a missing socket is a transport error
with err -2, as with Docker):

1. the explicit path argument (`podman_connect_path(path)`)
2. `CONTAINER_HOST`, in the `unix://` form (`unix:///run/user/1000/podman/podman.sock`); a `tcp://`
   or `ssh://` value is not a unix socket and is skipped
3. `$XDG_RUNTIME_DIR/podman/podman.sock` (rootless)
4. `/run/podman/podman.sock` (rootful)

`podman_socket_path(explicit, container_host, xdg_runtime)` is the pure rule (all three are `*Bytes`,
empty when not given). `podman_connect_default()` reads the environment and calls it.

## Rootless: the socket must be started

Podman has no daemon by default. A client needs the API service running:

```sh
systemctl --user enable --now podman.socket     # socket activation, the usual way
# or, in the foreground for a test:
podman system service --time=0 unix://$XDG_RUNTIME_DIR/podman/podman.sock
```

Nothing in this repository starts it. Where no podman socket exists, the e2e test is skipped.

## libpod paths

The calls use the version-less prefix `/libpod/` (Podman accepts it next to the Docker `/containers/`
paths). Paths built here:

| call | request |
|---|---|
| `podman_pod_create(c, name)` | POST `/libpod/pods/create`, body `{"name": ...}` |
| `podman_pod_list(c)` | GET `/libpod/pods/json` |
| `podman_pod_inspect(c, id)` | GET `/libpod/pods/{id}/json` |
| `podman_pod_start(c, id)` | POST `/libpod/pods/{id}/start` |
| `podman_pod_stop(c, id, timeout_s)` | POST `/libpod/pods/{id}/stop?t=N` |
| `podman_pod_rm(c, id, force)` | DELETE `/libpod/pods/{id}?force=0|1` |
| `podman_generate_kube(c, pod)` | GET `/libpod/generate/kube?names=POD` (YAML body) |
| `podman_play_kube(c, yaml)` | POST `/libpod/play/kube` with the YAML as the body |
| `podman_info(c)` | GET `/libpod/info` |
| `podman_libpod_version(c)` | GET `/libpod/version` |
| `podman_healthcheck_run(c, id)` | POST `/libpod/containers/{id}/healthcheck`; body `Status` is `healthy` or `unhealthy` |

Results are `*DockerResult`, so `docker_ok` applies. `podman_pod_id(r)` reads `Id`;
`podman_health_status(r)` reads `Status`.

## Not in this version

- `container checkpoint` and `restore`: they need CRIU on the host and a real Podman to test; left
  out until one is available.
- Pod creation options beyond the name (ports, networks, volumes); the create body is only the name.
- `generate kube` options (service, type); only the pod name is sent.
- No TLS, no `ssh://` remotes, no streaming (the whole response is read, as in docker.snd).

## Known test status

- `lib/x86_64/linux/unix-socket_test.snd`: PASS.
- `lib/any/cloud/podman-libpod_test.snd`: PASS (7 of 7 tests in the file).
- `lib/any/cloud/podman-socket_test.snd`: FAIL, 6 of 7 tests pass. The failing test is "a client on a
  socket path held in a *Bytes reports a missing socket as a transport error" (docker_connect_unix_bytes
  then docker_ping). Its cause is not yet identified: unix_connect_u8 passes its own -ENOENT test.
- `lib/any/cloud/podman_test.snd` (fake Podman): blocked by a forked child that reads the request through a helper returning
  `*Bytes` and gets 0 bytes (the same bug as `docker_test.snd`); not reported: the run stopped
  after podman-libpod_test without its summary line.
- `ci/podman-e2e.sh`: the end-to-end test is skipped where no podman socket exists. Not compiled.
- Coverage for podman-socket: podman_env and podman_socket_default not exercised.

Not verified: the libpod request shapes against a real Podman service; `play kube` with a YAML body;
the refactor of docker_test.snd onto fake_engine.snd (its 7 of 18 status has not been re-run).

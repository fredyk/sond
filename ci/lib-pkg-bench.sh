#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# How much prebuilt library objects save: builds the standard library's objects
# (`sond pkg build lib pkg`), then compiles programs that include library modules with them and
# without them (SOND_NO_PKG=1), RUNS times each, every compile with a fresh HOME so the build
# cache never answers. Prints the wall time of each compile, the compiler's `sondc-pkg:` line
# (how many modules came prebuilt), and checks that the two builds of a runnable program print
# the same and exit the same.
# usage: docker run --rm -v "$PWD":/src -w /src debian:trixie ./ci/lib-pkg-bench.sh   (env RUNS=3)
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
command -v cargo >/dev/null || curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
nproc
(cd compiler && cargo build --release -q --bin sondc --bin sond)
ROOT="$PWD"
SONDC="$ROOT/compiler/target/release/sondc"
W=$(mktemp -d)
rm -rf "$ROOT/pkg"
t0=$(date +%s.%N)
"$ROOT/compiler/target/release/sond" pkg build "$ROOT/lib" "$ROOT/pkg"
echo "pkg build: $(python3 -c "import time,sys; print(round(time.time()-float(sys.argv[1]),1))" "$t0")s, $(du -sh "$ROOT/pkg" | cut -f1)"
cat > "$W/clock.py" <<'PY'
import os, subprocess, sys, tempfile, time
mode, out = sys.argv[1], sys.argv[2]
env = dict(os.environ, HOME=tempfile.mkdtemp(), SONDC_TIMINGS="1")
env.pop("SOND_NO_PKG", None)
if mode == "source":
    env["SOND_NO_PKG"] = "1"
t0 = time.perf_counter()
r = subprocess.run(sys.argv[3:] + ["-o", out], env=env, capture_output=True, text=True)
wall = time.perf_counter() - t0
pkg = [l for l in r.stderr.splitlines() if l.startswith("sondc-pkg:")]
codegen = [l.split()[-1] for l in r.stderr.splitlines() if l.startswith("sondc-timing: codegen")]
print(f"{wall:.3f} rc={r.returncode} codegen={codegen[0] if codegen else '-'} {pkg[0] if pkg else ''}")
if r.returncode != 0:
    print(r.stderr[-600:])
PY
# name | runnable (1: run both builds and compare) | compile arguments
while IFS='|' read -r name runnable args; do
	[ -n "$name" ] || continue
	for mode in source prebuilt; do
		for run in $(seq 1 "${RUNS:-3}"); do
			# shellcheck disable=SC2086
			printf '%s %s run%s: %s\n' "$name" "$mode" "$run" "$(python3 -I "$W/clock.py" "$mode" "$W/$name.$mode" "$SONDC" $args)"
		done
	done
	if [ "$runnable" = 1 ]; then
		a=$("$W/$name.source" 2>&1; echo "exit=$?")
		b=$("$W/$name.prebuilt" 2>&1; echo "exit=$?")
		if [ "$a" = "$b" ]; then echo "$name: same output and exit code ($(echo "$b" | tail -1))"; else echo "$name: DIFFERENT"; echo "$a" | tail -5; echo "$b" | tail -5; exit 1; fi
	fi
done <<EOF
trivial|1|$ROOT/benches/build/trivial.snd
tls_json_pg|1|$ROOT/benches/build/tls_json_pg.snd
http_echo|0|$ROOT/examples/host/net/http-echo/http-echo.snd
secure_echo|0|$ROOT/examples/host/net/secure-echo/secure-echo.snd
json_test|1|$ROOT/lib/any/json_test.snd --test
https_test|1|$ROOT/lib/any/tls/https_test.snd --test
pg_client_test|1|$ROOT/lib/any/db/postgres/client_test.snd --test
EOF
echo "SKIPPED modules: $(wc -l < "$ROOT/pkg/x86_64-linux/SKIPPED")"
cut -d: -f2- "$ROOT/pkg/x86_64-linux/SKIPPED" | sort | uniq -c | sort -rn | head -12

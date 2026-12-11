#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Builds sondc, runs the Sond engine's own tests (RFC-0021), then starts the engine as its own
# process on a fresh unix socket and runs the Docker client library against it
# (ci/engine-conformance.snd), and the real docker CLI when Debian's docker-cli can be installed
# in this throwaway container. The engine never runs a container in this phase.
# usage (from the repository root, in a debian:trixie container): ./ci/engine-conformance.sh
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
(cd compiler && cargo build -q --release 2>&1 | tail -20) || exit 1
sond=./compiler/target/release/sond
sondc=./compiler/target/release/sondc
dir=/run/sond-engine-ci
sock=$dir/engine.sock
rm -rf "$dir" && mkdir -m 0700 "$dir"
g=0; r=0
pass() { g=$((g+1)); echo "PASS $1"; }
fail() { r=$((r+1)); echo "FAIL $1"; }

for t in lib/any/stack_array_spill_overlap_repro_test.snd lib/any/global_const_slice_end_repro_test.snd lib/any/syscall_result_stack_view_repro_test.snd lib/any/cloud/engine/read_request_crash_repro_test.snd lib/any/cloud/engine/api_test.snd lib/any/cloud/engine/server_test.snd; do
	# Output to a file, not $(...): a test child that blocks would keep a pipe open past the timeout.
	if timeout -k 10 300 "$sond" test "$t" >"$dir/t.out" 2>&1 </dev/null; then pass "$t"; else fail "$t"; grep -E "FAILED|failed|error|signal" "$dir/t.out" | grep -vx FAILED | cut -c1-200 | head -8; tail -c 300 "$dir/t.out"; echo; fi
	grep -v "^warning\|^ *|\|^ *-->\|^ *= " "$dir/t.out" | head -80
done

if ! timeout 300 "$sondc" engine/sond-engine.snd -o "$dir/sond-engine" 2>&1 | grep -v "^warning\|^ *|\|^ *-->\|^ *= " | head -40; then :; fi
if [ ! -x "$dir/sond-engine" ]; then
	fail "build engine/sond-engine.snd"
	echo "ENGINE CONFORMANCE green=$g red=$r"
	exit 1
fi
pass "build engine/sond-engine.snd"
"$dir/sond-engine" "$sock" >"$dir/engine.log" 2>&1 &
epid=$!
i=0; while [ ! -S "$sock" ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i+1)); done
if [ -S "$sock" ]; then pass "engine listens on $sock"; else fail "engine listens on $sock"; fi
echo "socket mode: $(stat -c '%a %F' "$sock" 2>&1)"
[ "$(stat -c %a "$sock" 2>/dev/null)" = "600" ] && pass "socket mode 0600" || fail "socket mode 0600"

if timeout -k 10 300 "$sond" test ci/engine-conformance.snd >"$dir/t.out" 2>&1 </dev/null; then pass ci/engine-conformance.snd; else fail ci/engine-conformance.snd; fi
grep -v "^warning\|^ *|\|^ *-->\|^ *= " "$dir/t.out" | head -80

if apt-get install -y -qq docker-cli >/dev/null 2>&1 && command -v docker >/dev/null; then
	echo "docker CLI: $(docker --version)"
	for cmd in "version" "info" "ps" "ps -a"; do
		echo "--- \$ docker $cmd"
		# shellcheck disable=SC2086
		if DOCKER_HOST="unix://$sock" timeout 30 docker $cmd 2>&1; then pass "docker $cmd"; else fail "docker $cmd"; fi
	done
else
	echo "docker CLI: not installable here, real-CLI checks SKIPPED"
fi

kill "$epid" 2>/dev/null
wait "$epid" 2>/dev/null
echo "engine log (last 20 lines):"; tail -20 "$dir/engine.log"
echo "ENGINE CONFORMANCE green=$g red=$r"
[ "$r" -eq 0 ]

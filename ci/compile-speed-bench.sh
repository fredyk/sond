#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Times sondc on generated programs of N functions (ci/compile-speed/gen.py), on the build host
# (in a debian:trixie container). Each run uses a fresh HOME, so the build cache never answers.
# usage (from the repository root, in a debian:trixie container): ./ci/compile-speed-bench.sh   (env SIZES="500 1000 2000 4000", RUNS=3, TEST=1 to run the timing test first)
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
[ -z "${PERF:-}" ] || apt-get install -y -qq linux-perf >/dev/null 2>&1 || true
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
grep -m1 "model name" /proc/cpuinfo
nproc
(cd compiler && cargo build --release -q)
ROOT="$PWD"
SONDC="$ROOT/compiler/target/release/sondc"
W=$(mktemp -d)
cat > "$W/clock.py" <<'PY'
import resource, subprocess, sys, time, os
env = dict(os.environ, HOME=sys.argv[1], SONDC_TIMINGS="1")
t0 = time.perf_counter()
r = subprocess.run(sys.argv[2:], env=env, capture_output=True, text=True)
wall = time.perf_counter() - t0
ru = resource.getrusage(resource.RUSAGE_CHILDREN)
print(f"wall={wall:.2f}s cpu={ru.ru_utime + ru.ru_stime:.2f}s rc={r.returncode}")
print("  " + " | ".join(l.split(": ", 1)[1] for l in r.stderr.splitlines() if l.startswith("sondc-timing: ")))
if r.returncode != 0:
    print(r.stderr[-800:])
PY
(cd "$ROOT/compiler" && for t in "--lib" "--test compile_phase_timings"; do cargo test --release $t 2>&1 | grep -E "test result|panicked|FAILED|^error|copied" | head -10; done)
cd "$W"
# JOBS: the sondc -j counts to time (SONDC_JOBS is read by the driver; clock.py passes the environment on).
for j in ${JOBS:-1 8}; do
export SONDC_JOBS=$j
for n in ${SIZES:-2000 4000}; do
	for run in $(seq 1 "${RUNS:-3}"); do
		seed=$((run * 7919 + n))
		python3 -I "$ROOT/ci/compile-speed/gen.py" "$n" "$seed"
		src="$W/p${n}_${seed}.snd"
		lines=$(wc -l < "$src")
		printf "jobs=%s functions=%s lines=%s run=%s: " "$j" "$n" "$lines" "$run"
		python3 -I "$W/clock.py" "$(mktemp -d -p "$W")" "$SONDC" "$src" -o "$W/out.bin"
		if [ -n "${PERF:-}" ] && [ "$run" = 1 ] && [ "$n" = "${PERF_SIZE:-$n}" ]; then
			HOME=$(mktemp -d -p "$W") perf record -F 2000 -g -o "$W/perf.data" -- "$SONDC" "$src" -o "$W/out.bin" >/dev/null 2>&1 || echo "perf unavailable"
			perf report -i "$W/perf.data" --no-children --stdio 2>/dev/null | grep -E '^ +[0-9]' | head -25 || true
		fi
	done
done
done

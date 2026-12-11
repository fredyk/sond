#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Builds the SIMD benchmarks (benches/simd/*.snd with sondc, go/ with the Go toolchain), runs
# them in ROUNDS interleaved rounds (each round runs every program once, so a slow moment of the
# machine hits every variant alike) and prints the median MB/s of each primitive and variant.
#
# usage: benches/simd/run.sh [rounds]     (env: SONDC, GO, WORK)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
rounds=${1:-7}
sondc=${SONDC:-$here/../../compiler/target/release/sondc}
go=${GO:-go}
work=${WORK:-$(mktemp -d)}
mkdir -p "$work"

for p in chacha20 sha256mb; do
	(cd "$here" && "$sondc" "$p.snd" -o "$work/$p")
done
(cd "$here/go" && "$go" build -o "$work/simdbench" .)

: >"$work/samples"
r=1
while [ "$r" -le "$rounds" ]; do
	for b in chacha20 sha256mb simdbench; do
		"$work/$b" >>"$work/samples"
	done
	r=$((r + 1))
done

if grep -q WRONG "$work/samples"; then
	grep WRONG "$work/samples" | sort -u
	exit 1
fi
printf '%-18s %-8s %8s\n' primitive variant "MB/s"
sort -k1,1 -k2,2 -k3,3n "$work/samples" | awk '
	function flush() { if (n) printf "%-18s %-8s %8d\n", k1, k2, v[int((n + 1) / 2)]; n = 0 }
	{ if ($1 != k1 || $2 != k2) { flush(); k1 = $1; k2 = $2 } v[++n] = $3 }
	END { flush() }'

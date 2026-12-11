#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Runs the SIMD benchmarks (benches/simd/run.sh) in a debian:trixie container.
# On a CPU without AVX2 the AVX2 variants are skipped (cpu_has_avx2() is 0).
# usage (from the repository root, in a debian:trixie container): ./ci/simd-bench.sh   (env ROUNDS, default 7)
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils golang-go >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
grep -m1 "model name" /proc/cpuinfo
(cd compiler && cargo build --release -q)
go version
sh benches/simd/run.sh "${ROUNDS:-7}"

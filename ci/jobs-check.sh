#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Checks the parallel codegen on the build host: the driver and codegen job tests, then the corpus
# (lib examples tests) compiled by sondc -j 1 and sondc -j 8 must match (ci/sondc-diff.sh).
# usage (from the repository root, in a debian:trixie container): ./ci/jobs-check.sh
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
grep -m1 "model name" /proc/cpuinfo
nproc
cd compiler
cargo build --release -q
cargo test --release --test compile_jobs
cargo test --release --lib jobs_tests
cd ..
sh ci/sondc-diff.sh ci/sondc-j1 ci/sondc-j8 lib examples tests

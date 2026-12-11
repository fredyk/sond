#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Builds the compiler, runs its Rust tests and every stdlib _test.snd, and sums them up (on the build host, in a debian:trixie container).
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler && cargo build -q --release 2>&1 | tail -20 || exit 1
cargo test --release 2>&1 | grep -E "^test result|FAILED|^error" | head -20
cd ..
g=0; r=0
for t in $(find lib -name "*_test.snd" | sort); do
	if out=$(timeout 300 ./compiler/target/release/sond test "$t" 2>&1); then g=$((g+1)); else r=$((r+1)); echo "FAIL $t: $(echo "$out" | tail -3 | tr '\n' ' ' | cut -c1-300)"; fi
done
echo "STDLIB green=$g red=$r"
tools/test-build-docs.sh >/dev/null 2>&1 && echo "DOCS green" || { echo "DOCS red"; tools/test-build-docs.sh 2>&1 | grep -E "FAIL" | head -5; }

#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Bitcoin-derived robustness tests (money conservation, double spend, hashes, signature vectors):
# builds the compiler and runs only the ledger and vector test files (on the build host, in a
# debian:trixie container). Small on purpose: one run is one build plus these files.
#
# Per file it prints the sond tally, then one summary line:
#   FILE <path> compiled=<0|1> passed=<n> failed=<n> waiting=<n>
# "waiting" counts the tests gated behind a feature named waiting_for_<primitive>: they are
# vendored and written, and compile only once that primitive exists in lib/.
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
start=$(date +%s)
cd compiler && cargo build -q --release 2>&1 | tail -20 || exit 1
cd ..
echo "BUILD seconds=$(( $(date +%s) - start ))"
files=${LEDGER_TESTS:-$(ls lib/any/ledger*_test.snd lib/any/hash_vectors*_test.snd lib/any/crypto/hash/sha512_test.snd 2>/dev/null)}
rc=0
for t in $files; do
	echo "=== sond test $t"
	out=$(timeout 600 ./compiler/target/release/sond test "$t" 2>&1)
	code=$?
	echo "$out" | tail -60
	passed=$(echo "$out" | grep -c ' \.\.\. ok')
	failed=$(echo "$out" | grep -cE ' \.\.\. (FAIL|fail|FAILED)')
	waiting=$(grep -c '^#\[feature(waiting_for_' "$t")
	compiled=1
	echo "$out" | grep -q 'test(s),' || compiled=0
	echo "FILE $t compiled=$compiled passed=$passed failed=$failed waiting=$waiting exit=$code"
	[ "$code" -eq 0 ] || rc=1
done
exit $rc

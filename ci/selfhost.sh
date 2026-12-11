#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Self-hosting gates (RFC-0020), on the build host, debian:trixie:
#   1. the differential harness's own test (fake compilers);
#   2. build the Rust sondc;
#   3. the Rust-side differential tests under compiler/tests/selfhost_*.rs (token dump today);
#   4. the Sond-side tests of lib/compiler;
#   5. unless SELFHOST_CORPUS=0: the harness over the whole corpus with two copies of the same sondc,
#      which measures how long the corpus differential takes and whether the compiler is
#      deterministic (a difference there is a difference stage1 vs stage2 can never close).
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
st=0

echo "== harness test"
sh ci/sondc-diff_test.sh || st=1

curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
echo "== build"
(cd compiler && cargo build -q --release 2>&1 | grep -E "^error" -A5 | head -40)
[ -x compiler/target/release/sondc ] || { echo "build failed"; exit 1; }

echo "== parser tests"
(cd compiler && cargo test -q --release --lib parser:: > /tmp/parser.log 2>&1) || st=1
grep -E "test result|FAILED|panicked" /tmp/parser.log | head -20

echo "== Rust-side selfhost differential tests"
(cd compiler && cargo test -q --release --test selfhost_lexer -- --nocapture > /tmp/selfhost.log 2>&1) || st=1
grep -vE "^\s*$|^running|Compiling|warning" /tmp/selfhost.log | tail -60

echo "== lib/compiler tests"
for t in lib/compiler/*_test.snd; do
	if out=$(timeout 600 ./compiler/target/release/sond test "$t" 2>&1); then
		echo "ok   $t: $(echo "$out" | tail -1)"
	else
		st=1; echo "FAIL $t:"; echo "$out" | tail -15
	fi
done

if [ "${SELFHOST_CORPUS:-1}" = 1 ]; then
	echo "== corpus differential, sondc against a copy of itself"
	cp compiler/target/release/sondc /tmp/sondc-copy
	SONDC_DIFF_KEEP=/tmp/diffkeep sh ci/sondc-diff.sh compiler/target/release/sondc /tmp/sondc-copy lib examples tests || st=1
	for k in $(ls /tmp/diffkeep 2>/dev/null | head -3); do
		echo "-- $k"; diff /tmp/diffkeep/$k/A/asm /tmp/diffkeep/$k/B/asm | head -10
		diff /tmp/diffkeep/$k/A/stderr /tmp/diffkeep/$k/B/stderr | head -5
	done
fi
echo "selfhost: status=$st"
exit $st

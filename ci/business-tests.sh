#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# RFC-0023 (business computing): builds the compiler and runs only the business-computing tests,
# the decimal core and decimal-field stdlib tests and the compiler's decimal-type tests (on the build host, in a
# debian:trixie container). Small on purpose: one run is one build plus these files.
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler && cargo build -q --release 2>&1 | tail -20 || exit 1
rc=0
for t in $(ls tests/decimal_*.rs 2>/dev/null); do
	name=$(basename "$t" .rs)
	echo "=== cargo test --test $name"
	timeout 900 cargo test -q --release --test "$name" 2>&1 | grep -vE '^\s*$' | tail -60
done
cd ..
for t in lib/any/decimal_test.snd lib/any/decimal_field_test.snd; do
	echo "=== sond test $t"
	if ! timeout 300 ./compiler/target/release/sond test "$t" 2>&1 | tail -80; then rc=1; fi
done
exit $rc

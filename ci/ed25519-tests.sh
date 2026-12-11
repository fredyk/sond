#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# The ed25519 suites and the RFC 8032 example selftests, in a debian:trixie container:
# builds the compiler with a pinned stable toolchain (cargo -j 2 to bound memory).
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
(cd compiler && cargo build -q -j 2)
rc=0
for t in lib/any/crypto/field/ed25519-field_test.snd lib/any/crypto/group/ed25519-group_test.snd \
	lib/any/crypto/scalar/ed25519-scalar_test.snd lib/any/crypto/sign/ed25519-sign_test.snd \
	lib/any/crypto/sign/ed25519-verify_test.snd; do
	./compiler/target/debug/sond test "$t" 2>&1 | tail -1 | sed "s|^|$t: |" || rc=1
	./compiler/target/debug/sond test "$t" >/dev/null 2>&1 || { echo "FAIL $t"; rc=1; }
done
for e in ed25519-field ed25519-group ed25519-sign ed25519-sign-h; do
	src=examples/host/crypto/$e/selftest.snd
	./compiler/target/debug/sondc "$src" -o "/tmp/$e" >/dev/null 2>&1 || { echo "FAIL build $src"; rc=1; continue; }
	out=$( (cd "examples/host/crypto/$e" && "/tmp/$e") 2>&1 | tail -1) || { echo "FAIL run $src: $out"; rc=1; continue; }
	echo "$src: $out"
done
exit $rc

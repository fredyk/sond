#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Builds sond and runs the S3 client library's test files and the hash and date modules it stands
# on (on the build host, in a debian:trixie container). Each file's own output is printed; any failure fails.
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler && cargo build -q --release 2>&1 | grep -E "^error" | head -20
cd ..
[ -x ./compiler/target/release/sond ] || { echo "BUILD red"; exit 1; }
status=0
for t in ${S3_TESTS:-lib/any/crypto/hash/sha256_test.snd lib/any/crypto/hash/sha256_stream_test.snd lib/any/crypto/mac/hmac-sha256_test.snd lib/any/cloud/s3-sigv4_test.snd}; do
	out=$(timeout 300 ./compiler/target/release/sond test "$t" 2>&1); rc=$?
	echo "== $t rc=$rc"
	echo "$out" | tail -40
	[ $rc -eq 0 ] || status=1
done
exit $status

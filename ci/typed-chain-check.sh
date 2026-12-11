#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Builds sondc once and runs every test file of the typed-pointer chain (the files the Docker
# client includes: hex, bufwriter, json, json_strict, and the cloud layer), printing each file's
# first compile or test error in one run. A file that compiles is reported PASS or FAIL with its
# test output. Never exits early, so one run shows every blocker of the chain.
# usage (from the repository root, in a debian:trixie container): ./ci/typed-chain-check.sh
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler && cargo build -q --release 2>&1 | tail -20
cd ..
sond=./compiler/target/release/sond
for t in lib/any/slice_field_call_repro_test.snd lib/any/encoding/hex_test.snd lib/any/bufwriter_test.snd lib/any/span_test.snd lib/any/slice_arg_repro_test.snd lib/any/json_test.snd lib/any/json_strict_test.snd lib/any/pkg/get_test.snd lib/any/cloud/http1-client_test.snd lib/any/cloud/docker_test.snd; do
	[ -f "$t" ] || { echo "MISSING $t"; continue; }
	out=$(timeout 300 "$sond" test "$t" 2>&1)
	rc=$?
	if [ $rc -eq 0 ]; then echo "PASS $t"; else
		echo "FAIL $t (exit $rc)"
		hits=$(echo "$out" | grep "^sondc:\|assert\|^test \|^FAILED\|coverage" | head -40)
		if [ -n "$hits" ]; then echo "$hits"; else echo "(no compiler or test line; raw tail)"; echo "$out" | tail -25; timeout 300 "$sond" test "$t" > /tmp/chain-rerun 2>&1; rc2=$?; echo "(rerun exit $rc2, last lines:)"; tail -15 /tmp/chain-rerun; fi
	fi
done

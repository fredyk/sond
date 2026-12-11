#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Runs the replicated-mode tests (RFC-0018) on the build host (in a debian:trixie container).
# Every step has a deadline, so a hung replica fails the run instead of holding it: the test
# binaries kill their replicas and print their logs. Output is line-buffered and --nocapture, so a
# test's messages reach the log as they happen.
set -u
export DEBIAN_FRONTEND=noninteractive
timeout 300 apt-get update -qq >/dev/null || exit 1
timeout 600 apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils iproute2 strace >/dev/null || exit 1
timeout 600 sh -c 'curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable' >/dev/null || exit 1
. "$HOME/.cargo/env"
cd compiler || exit 1
timeout 1500 stdbuf -oL cargo test --release --test replicated_mode --test replicated_run -- --test-threads=1 --nocapture > /tmp/replicated-test.log 2>&1
rc=$?
tail -300 /tmp/replicated-test.log
echo "replicated tests exit: $rc"
cd .. || exit 1
timeout 300 stdbuf -oL bash examples/host/replicated/demo.sh compiler/target/release/sondc > /tmp/replicated-demo.log 2>&1
drc=$?
cat /tmp/replicated-demo.log
echo "demo exit: $drc"
[ $rc -ne 0 ] && exit $rc
exit $drc

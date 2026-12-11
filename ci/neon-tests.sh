#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Runs the AArch64 NEON vector tests for real: cross-built static binaries under qemu-user
# (on the build host, in a debian:trixie container). SOND_REQUIRE_AARCH64 turns a missing tool into a failure.
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils gcc-aarch64-linux-gnu libc6-dev-arm64-cross qemu-user >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler || exit 1
SOND_REQUIRE_AARCH64=1 cargo test --release --lib neon_tests 2>&1 | grep -E "^test |test result|panicked|left:|right:|^error" | head -60

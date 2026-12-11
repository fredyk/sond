#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# The whole cargo test suite on the build host, summarised: one line per result and each failure's name.
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler
cargo test --release --no-fail-fast 2>&1 | grep -E "Running|test result|FAILED|panicked" | grep -v "^test .* ok$" | cut -c1-220

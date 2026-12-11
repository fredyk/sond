#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Probe: two identical serial builds to one output path, compared; prints the strings near the difference.
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
(cd compiler && cargo build --release -q)
S="$PWD/compiler/target/release/sondc"
src=$(find examples -name "*.snd" -type f | LC_ALL=C sort | head -1)
echo "program: $src"
W=$(mktemp -d)
mkdir -p "$W/h1" "$W/h2" "$W/out"
HOME="$W/h1" "$S" -j 1 "$src" -o "$W/out/prog" >/dev/null 2>&1; cp "$W/out/prog" "$W/first"
HOME="$W/h2" "$S" -j 1 "$src" -o "$W/out/prog" >/dev/null 2>&1; cp "$W/out/prog" "$W/second"
cmp -l "$W/first" "$W/second" | wc -l
echo "--- strings in the first, near 13602:"
dd if="$W/first" bs=1 skip=13500 count=200 2>/dev/null | strings
echo "--- strings in the second, near 13602:"
dd if="$W/second" bs=1 skip=13500 count=200 2>/dev/null | strings
echo "--- all strings of the first that look like paths or temp names:"
strings "$W/first" | grep -E "/|sondtmp|\.s$|\.snd|prog" | head -20

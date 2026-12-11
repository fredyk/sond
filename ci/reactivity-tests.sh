#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Runs the RFC-0019 reactivity tests (`on change` / `on write`): the parser, the lowering pass, the
# compiled programs that watch a variable, and the examples under examples/host/reactivity, each
# compiled by sondc and checked against its .expected output (on the build host, in a debian:trixie container).
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler || exit 1
cargo test --release --no-fail-fast watch 2>&1 | grep -E "^test |test result|panicked|left:|right:|^error" | head -150
cargo test --release --no-fail-fast struct_value_copy 2>&1 | grep -E "^test |test result|panicked|left:|right:|^error" | head -20
cargo build -q --release 2>&1 | tail -5
cd ..
g=0; r=0
for snd in examples/host/reactivity/*/*.snd; do
	name=$(basename "$snd" .snd)
	dir=$(dirname "$snd")
	bin="$(mktemp -d)/$name.bin"
	if ./compiler/target/release/sondc "$snd" -o "$bin" >/dev/null 2>"$bin.err" && "$bin" >"$bin.out" 2>&1 && diff -q "$bin.out" "$dir/$name.expected" >/dev/null; then
		g=$((g+1))
	else
		r=$((r+1)); echo "FAIL $snd: $(head -3 "$bin.err" 2>/dev/null) $(diff "$bin.out" "$dir/$name.expected" 2>/dev/null | head -6 | tr '\n' ' ')"
	fi
done
echo "EXAMPLES green=$g red=$r"

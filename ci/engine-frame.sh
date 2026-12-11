#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Prints engine_read_request's frame: the prologue, the callee-saved spill slots, where the
# u8[4096] buffer handed to unix_recv lives, and the epilogue. A diagnostic, exit 0 always.
# usage (from the repository root, in a debian:trixie container): ./ci/engine-frame.sh
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
(cd compiler && cargo build -q --release 2>&1 | grep -v "^warning" | tail -5)
dir=/run/sond-engine-frame
rm -rf "$dir" && mkdir -m 0700 "$dir"
timeout 300 ./compiler/target/release/sondc engine/sond-engine.snd -o "$dir/sond-engine" 2>&1 | grep -v "^warning\|^ *|\|^ *-->\|^ *= " | tail -5
for fn in engine_read_request unix_recv; do
	echo "--- $fn: rsp/rbp/callee-saved/lea/call/ret lines"
	objdump -d --no-show-raw-insn "$dir/sond-engine" | awk "/<$fn>:/,/^\$/" \
		| grep -E "rsp|rbp\)|%r1[2-5]|%rbx|lea|call|ret|>:" | head -60
done
exit 0

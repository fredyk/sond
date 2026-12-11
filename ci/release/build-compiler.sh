#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# build-compiler.sh TARGET DEST: build sondc and sond for one release target as static musl
# binaries and install both into DEST (created).
#
#   linux-amd64  x86_64-unknown-linux-musl
#   linux-arm64  aarch64-unknown-linux-musl, linked by aarch64-linux-gnu-gcc (AARCH64_LINKER)
#
# Rust links musl targets statically against the musl it ships (musl 1.2.5 since Rust 1.93), so
# the host needs only a C compiler driver for the target. The build is locked to Cargo.lock,
# symbols are stripped and the build machine's paths are remapped, so the binaries carry none.
# Every binary is checked to be statically linked (CHECK_STATIC=0 skips it, for tests).
#
# Environment: CARGO (default cargo), CARGO_TARGET_DIR (default compiler/target), AARCH64_LINKER.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
target=${1:?usage: build-compiler.sh TARGET DEST}
dest=${2:?usage: build-compiler.sh TARGET DEST}
case $target in
linux-amd64) triple=x86_64-unknown-linux-musl ;;
linux-arm64)
	triple=aarch64-unknown-linux-musl
	export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=${AARCH64_LINKER:-aarch64-linux-gnu-gcc} ;;
*) echo "build-compiler: unknown target $target (linux-amd64 or linux-arm64)" >&2; exit 2 ;;
esac
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/compiler/target}
export CARGO_PROFILE_RELEASE_STRIP=symbols
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--remap-path-prefix=$root=/sond --remap-path-prefix=${HOME:-/root}=/home"
"${CARGO:-cargo}" build --release --locked --manifest-path "$root/compiler/Cargo.toml" \
	--target "$triple" --bin sondc --bin sond
mkdir -p "$dest"
for bin in sondc sond; do
	built=$CARGO_TARGET_DIR/$triple/release/$bin
	[ -f "$built" ] || { echo "build-compiler: cargo left no $bin for $triple" >&2; exit 1; }
	if [ "${CHECK_STATIC:-1}" = 1 ]; then
		kind=$(file -b "$built")
		case $kind in
		*"statically linked"* | *"static-pie linked"*) ;;
		*) echo "build-compiler: $bin is not statically linked: $kind" >&2; exit 1 ;;
		esac
	fi
	install -m 755 "$built" "$dest/$bin"
done
echo "build-compiler: $target: $(cd "$dest" && echo sondc sond)"

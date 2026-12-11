#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# smoke.sh TARGET BIN_DIR STDLIB_DIR TEST_FILE VERSION: smoke-test one target's release binaries
# before they are published.
#
# The binaries in BIN_DIR (sondc and sond) are installed with the released standard library
# (STDLIB_DIR, the staged lib/sond) into a throwaway HOME, the layout the packages install to
# (~/.local/bin, ~/.local/lib/sond). Then:
#   - `sondc --version` and `sond --version` must report VERSION;
#   - a hello program is compiled and run (it must print its greeting and exit 42);
#   - `sond test` runs one small library test, copied into the installed library so that it
#     resolves its includes against the released library and not against a source tree.
#
# Exit 0: passed. Exit 1: failed. Exit 77: this machine cannot run TARGET's binaries, so the
# target is unverified (and must not be published). Each target says how it is run here:
#   linux-amd64  natively
#   linux-arm64  under qemu-user (qemu-aarch64); sondc's default code generator emits x86-64
#                and links with the `cc` it finds, which here is the host's x86-64 one
set -uo pipefail
usage="usage: smoke.sh TARGET BIN_DIR STDLIB_DIR TEST_FILE VERSION"
target=${1:?$usage}
bins=${2:?$usage}
stdlib=${3:?$usage}
test_file=${4:?$usage}
version=${5:?$usage}
say() { echo "smoke $target: $*"; }
# The test's place in the library (lib/any/x_test.snd -> any/x_test.snd), then every path made
# absolute: the test runs from a scratch directory.
rel=${test_file#*lib/}
abs() { (cd "$(dirname "$1")" 2>/dev/null && echo "$PWD/$(basename "$1")"); }
for p in bins stdlib test_file; do
	a=$(abs "${!p}") && [ -e "$a" ] || { say "no such file or directory: ${!p}"; exit 1; }
	printf -v "$p" '%s' "$a"
done

case $target in
linux-amd64) run=() ;;
linux-arm64)
	command -v qemu-aarch64 >/dev/null || { say "no qemu-aarch64 here: unverified"; exit 77; }
	run=(qemu-aarch64) ;;
*) say "no way to run $target binaries on this machine: unverified"; exit 77 ;;
esac

box=$(mktemp -d "${TMPDIR:-/tmp}/smoke-$target.XXXXXX")
trap 'rm -rf "$box"' EXIT
export HOME=$box/home
mkdir -p "$HOME/.local/bin" "$HOME/.local/lib" "$box/work"
cp -a "$bins/." "$HOME/.local/bin/"
cp -a "$stdlib" "$HOME/.local/lib/sond"
printf 'fn main() -> i64 {\n    print("hello from Sond\\n")\n    42\n}\n' >"$box/work/hello.snd"
cd "$box/work" || exit 1

for bin in sondc sond; do
	got=$(timeout 60 "${run[@]}" "$HOME/.local/bin/$bin" --version 2>&1)
	say "$bin --version: $got"
	[ "$got" = "$bin $version" ] || { say "$bin reports \`$got\`, the release is $version"; exit 1; }
done

sondc=("${run[@]}" "$HOME/.local/bin/sondc")
out=$(timeout 300 "${sondc[@]}" hello.snd -o hello 2>&1) || { say "compile failed: $(printf '%s' "$out" | tail -3 | tr '\n' ' ')"; exit 1; }
got=$(timeout 60 ./hello); code=$?
say "hello: exit=$code stdout=$got"
[ "$code" = 42 ] && [ "$got" = "hello from Sond" ] || { say "hello failed"; exit 1; }

# `sond test`: under emulation the sond binary runs its sibling sondc directly, so the sibling it
# finds is a native wrapper that runs the emulated compiler (what binfmt_misc would do).
sond_bin=$HOME/.local/bin/sond
if [ ${#run[@]} -gt 0 ]; then
	mkdir -p "$box/emu"
	cp "$HOME/.local/bin/sond" "$box/emu/sond"
	printf '#!/bin/sh\nexec %s "%s" "$@"\n' "${run[*]}" "$HOME/.local/bin/sondc" >"$box/emu/sondc"
	chmod +x "$box/emu/sondc"
	sond_bin=$box/emu/sond
fi
mkdir -p "$HOME/.local/lib/sond/$(dirname "$rel")"
cp "$test_file" "$HOME/.local/lib/sond/$rel"
out=$(timeout 600 "${run[@]}" "$sond_bin" test "$HOME/.local/lib/sond/$rel" 2>&1); rc=$?
say "sond test $rel: rc=$rc $(printf '%s' "$out" | tail -2 | tr '\n' ' ' | cut -c1-200)"
[ $rc = 0 ] || exit 1
say "passed"

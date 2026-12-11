#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# stage-stdlib.sh SRC_LIB DEST: copy the standard library as it ships, into a new DEST.
# Only library sources (*.snd) go; tests never do: no *_test.snd, no *test.snd (a vector check
# such as poly1305_blocktest.snd), nothing under a tests/ directory, and no other file type
# (generators, notes): a release carries the library, not what develops it.
# The test framework itself (x86_64/linux/testing.snd) is a library and ships.
set -euo pipefail
src=${1:?usage: stage-stdlib.sh SRC_LIB DEST}
dest=${2:?usage: stage-stdlib.sh SRC_LIB DEST}
[ -d "$src" ] || { echo "stage-stdlib: no library at $src" >&2; exit 1; }
[ ! -e "$dest" ] || { echo "stage-stdlib: $dest already exists" >&2; exit 1; }
mkdir -p "$dest"
src=$(cd "$src" && pwd)
(cd "$src" && find . -type d \( -name tests -o -name test -o -name testdata -o -name fixtures \) -prune -o \
	-type f -name '*.snd' ! -name '*test.snd' -print) | sort | while IFS= read -r f; do
	mkdir -p "$dest/$(dirname "$f")"
	cp "$src/$f" "$dest/$f"
done

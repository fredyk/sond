#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Runs the tests named in ci/run-lib-tests.list on the build host and prints each failure's own message.
# A line is a unit-test filter ("name"), or an integration test ("--test FILE"). Run it from the
# repo root: the list lives in the tree because the container runner forwards no environment.
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler || exit 1
while read -r t; do
	[ -n "$t" ] || continue
	echo "== $t"
	case "$t" in
	--test\ *) set -- $t; cargo test --release "$1" "$2" ;;
	*) cargo test --release --lib "$t" ;;
	esac 2>&1 | grep -E "^error|-->|panicked|left|right|test result|^test .*(FAILED|ok)$" -A6 | cut -c1-300 | head -40
done < ../ci/run-lib-tests.list

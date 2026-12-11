#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Builds sondc and runs the Docker client library's tests on the build host (in a debian:trixie container):
# the unit tests against a fake Engine API on a unix socket, then the end-to-end test against the
# Docker daemon, if its socket is reachable from the container.
# usage (from the repository root, in a debian:trixie container): ./ci/docker-lib-tests.sh
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
cd compiler && cargo build -q --release 2>&1 | tail -20 || exit 1
cd ..
sond=./compiler/target/release/sond
g=0; r=0
for t in lib/x86_64/linux/unix-socket_test.snd $(find lib/any/cloud -name "*_test.snd" 2>/dev/null | sort); do
	if out=$(timeout 300 "$sond" test "$t" 2>&1); then g=$((g+1)); echo "PASS $t"; else r=$((r+1)); echo "FAIL $t"; echo "$out" | grep -v "^warning\|^ *|\|^ *-->\|^ *= " | head -150; fi
done
echo "DOCKER LIB UNIT green=$g red=$r"
if [ -S /var/run/docker.sock ]; then
	echo "docker.sock: present, running the end-to-end tests"
	if out=$(timeout 900 "$sond" test ci/docker-e2e.snd 2>&1); then echo "E2E green"; else r=$((r+1)); echo "E2E red"; echo "$out" | head -150; fi
else
	echo "docker.sock: ABSENT in this container, end-to-end tests SKIPPED (the unit tests cover the client)"
fi
[ "$r" -eq 0 ]

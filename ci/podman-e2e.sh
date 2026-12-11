#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Builds sondc and runs the Podman client's tests on the build host (in a debian:trixie container): the unit
# tests need no Podman (discovery, targets, bodies, and calls against a fake Podman in a fork), and
# the end-to-end test runs only when a Podman API socket exists in the container. The build host has none,
# so there the end-to-end test is skipped.
# usage (from the repository root, in a debian:trixie container): ./ci/podman-e2e.sh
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
for t in lib/x86_64/linux/unix-socket_test.snd lib/any/cloud/podman-socket_test.snd lib/any/cloud/podman-libpod_test.snd lib/any/cloud/podman_test.snd; do
	[ -f "$t" ] || continue
	if out=$(timeout 300 "$sond" test "$t" 2>&1); then g=$((g+1)); echo "PASS $t"; else r=$((r+1)); echo "FAIL $t"; echo "$out" | grep -v "^warning\|^ *|\|^ *-->\|^ *= " | head -150; fi
done
echo "PODMAN LIB UNIT green=$g red=$r"
if [ -S "${XDG_RUNTIME_DIR:-/nonexistent}/podman/podman.sock" ] || [ -S /run/podman/podman.sock ] || [ -n "${CONTAINER_HOST:-}" ]; then
	echo "podman socket: present, running the end-to-end tests"
	if out=$(timeout 900 "$sond" test ci/podman-e2e.snd 2>&1); then echo "E2E green"; else r=$((r+1)); echo "E2E red"; echo "$out" | head -150; fi
else
	echo "podman socket: ABSENT in this container, end-to-end tests SKIPPED"
fi
[ "$r" -eq 0 ]

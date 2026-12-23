#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# lib-tarball.sh STDLIB VERSION OUT: write OUT/sond-lib-VERSION.tgz from a staged stdlib payload.
#
# The payload is the one the sond-stdlib package ships, laid out for an install prefix:
#   lib/sond/          the library sources (no tests)
#   lib/sond-pkg/<t>/  every module prebuilt for target <t> as an object (.o) with its meta, all of
#                      them grouped in libsond.a, with MANIFEST and SKIPPED (sond pkg build)
#   include/sond/      each module's C header (.h) and Sond header (.snd)
# The tarball carries the same three trees under the names a standalone copy uses: lib/, pkg/ and
# include/, side by side, which is the layout sondc looks for prebuilt objects in (pkg/ beside lib/).
# Nothing else goes in. The bytes depend on the payload only (sorted names, no times, no owners).
set -euo pipefail
std=${1:?usage: lib-tarball.sh STDLIB VERSION OUT}
version=${2:?usage: lib-tarball.sh STDLIB VERSION OUT}
out=${3:?usage: lib-tarball.sh STDLIB VERSION OUT}
for d in lib/sond lib/sond-pkg include/sond; do
	[ -d "$std/$d" ] || { echo "lib-tarball: the payload has no $d" >&2; exit 1; }
done
tgz=$out/sond-lib-$version.tgz
[ ! -e "$tgz" ] || { echo "lib-tarball: $tgz already exists" >&2; exit 1; }
mkdir -p "$out"
work=$(mktemp -d "${TMPDIR:-/tmp}/lib-tarball.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/t"
cp -a "$std/lib/sond" "$work/t/lib"
cp -a "$std/lib/sond-pkg" "$work/t/pkg"
cp -a "$std/include/sond" "$work/t/include"
tar -C "$work/t" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode=u+rw,go+r,go-w \
	-cf - lib pkg include | gzip -n -9 >"$work/sond-lib.tgz"
mv "$work/sond-lib.tgz" "$tgz"
echo "lib-tarball: $tgz $(du -h "$tgz" | cut -f1)"

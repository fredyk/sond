#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# stage-stdlib-package.sh ROOT DEST: lay out the sond-stdlib package's payload in DEST from the
# source tree ROOT. DEST may exist (the packaging step creates it) but must not hold lib/sond yet.
#
#   lib/sond/                 the standard library as it ships (stage-stdlib.sh: no tests)
#   share/sond/Sond.md        the compact language reference (tools/build-docs.sh)
#   share/man/man1/*.1        the sondc and sond man pages
#
# A release never ships without its reference: if Sond.md cannot be built, nothing is staged.
# The result is checked to carry no test and no source (check-no-sources.sh).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${1:?usage: stage-stdlib-package.sh ROOT DEST}
dest=${2:?usage: stage-stdlib-package.sh ROOT DEST}
root=$(cd "$root" && pwd)
mkdir -p "$dest"
dest=$(cd "$dest" && pwd)
mkdir -p "$dest/share/sond" "$dest/share/man/man1"
SOND_MD_OUT="$dest/share/sond/Sond.md" "$root/tools/build-docs.sh" >/dev/null ||
	{ echo "stage-stdlib-package: the language reference (Sond.md) did not build" >&2; exit 1; }
[ -s "$dest/share/sond/Sond.md" ] || { echo "stage-stdlib-package: Sond.md is empty" >&2; exit 1; }
"$here/stage-stdlib.sh" "$root/lib" "$dest/lib/sond"
install -m 644 "$root/docs/man/sondc.1" "$root/docs/man/sond.1" "$dest/share/man/man1/"
"$here/check-no-sources.sh" "$dest"
echo "stage-stdlib-package: $(find "$dest/lib/sond" -name '*.snd' | wc -l) library files"

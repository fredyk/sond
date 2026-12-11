#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# check-no-sources.sh TREE...: fail if any tree holds something a release must never carry:
# a test (*_test.snd, *test.snd, a tests/ directory, even empty) or compiler and tooling sources
# (*.rs, Cargo.*, *.py, *.sh). Every offending path is listed. A missing tree is a failure too.
set -uo pipefail
[ $# -gt 0 ] || { echo "usage: check-no-sources.sh TREE..." >&2; exit 2; }
bad=0
for tree in "$@"; do
	if [ ! -d "$tree" ]; then echo "check-no-sources: no tree at $tree" >&2; bad=1; continue; fi
	found=$(find "$tree" \( -type d \( -name tests -o -name test -o -name testdata -o -name fixtures \) \) -o \
		\( -type f \( -name '*test.snd' -o -name '*.rs' -o -name 'Cargo.*' -o -name '*.py' -o -name '*.sh' \) \))
	if [ -n "$found" ]; then
		echo "check-no-sources: $tree carries what a release must not:" >&2
		printf '  %s\n' $found >&2
		bad=1
	fi
done
exit $bad

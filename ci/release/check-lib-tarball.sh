#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# check-lib-tarball.sh TGZ SONDC: check a sond-lib tarball (lib-tarball.sh) before it ships.
#
#   - only lib/, pkg/ and include/; no test and no compiler source (check-no-sources.sh);
#   - every pkg/<target>/MANIFEST lists exactly the objects beside it, each with the sha256 of the
#     object and of its meta;
#   - every pkg/<target>/libsond.a holds exactly the listed objects, and no symbol is defined twice
#     in it;
#   - every object of the first target (x86_64-linux) has its C header and its Sond header;
#   - every C header parses (cc -fsyntax-only) and every Sond header parses under SONDC
#     (--entry-info).
# Every failure is listed; the exit status is 1 if there was any.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tgz=${1:?usage: check-lib-tarball.sh TGZ SONDC}
sondc=${2:?usage: check-lib-tarball.sh TGZ SONDC}
[ -f "$tgz" ] || { echo "check-lib: no tarball at $tgz" >&2; exit 1; }
work=$(mktemp -d "${TMPDIR:-/tmp}/check-lib.XXXXXX")
trap 'rm -rf "$work"' EXIT
x=$work/x; mkdir -p "$x"
tar -xzf "$tgz" -C "$x" || { echo "check-lib: $tgz does not extract" >&2; exit 1; }
bad=0
fail() { echo "check-lib: $*" >&2; bad=1; }

top=$(cd "$x" && ls -A | sort | tr '\n' ' ')
[ "$top" = "include lib pkg " ] || fail "the top level is '$top', not 'include lib pkg'"
"$here/check-no-sources.sh" "$x" || bad=1

first=x86_64-linux
for tdir in "$x"/pkg/*/; do
	t=$(basename "$tdir")
	[ -f "$tdir/MANIFEST" ] || { fail "pkg/$t has no MANIFEST"; continue; }
	listed=$(grep -v '^#' "$tdir/MANIFEST" | awk '{print $4}' | sort)
	present=$(cd "$tdir" && find . -name '*.o' -type f | sed 's|^\./||' | sort)
	[ "$listed" = "$present" ] || fail "pkg/$t/MANIFEST does not list exactly the objects beside it: $(diff <(echo "$listed") <(echo "$present") | grep '^[<>]' | tr '\n' ' ')"
	while read -r key sum msum path; do
		case $key in '#'* | '') continue ;; esac
		[ -f "$tdir/$path" ] || continue
		[ "$(sha256sum "$tdir/$path" | cut -d' ' -f1)" = "$sum" ] || fail "pkg/$t/$path is not the object its MANIFEST lists"
		m=$tdir/${path%.o}.meta
		[ -f "$m" ] && [ "$(sha256sum "$m" | cut -d' ' -f1)" = "$msum" ] || fail "pkg/$t/${path%.o}.meta is missing or not the one its MANIFEST lists"
	done <"$tdir/MANIFEST"
	a=$tdir/libsond.a
	if [ ! -f "$a" ]; then fail "pkg/$t has no libsond.a"
	else
		members=$(ar t "$a" | sort)
		want=$(echo "$listed" | sed 's|\.o$||; s|/|__|g; s|$|.o|' | sort)
		[ "$members" = "$want" ] || fail "pkg/$t/libsond.a does not hold exactly the listed objects: $(diff <(echo "$want") <(echo "$members") | grep '^[<>]' | tr '\n' ' ')"
		dup=$(nm --defined-only -g "$a" 2>/dev/null | awk 'NF == 3 {print $3}' | sort | uniq -d | head -5 | tr '\n' ' ')
		[ -z "$dup" ] || fail "pkg/$t/libsond.a defines these more than once: $dup"
	fi
done
[ -d "$x/pkg/$first" ] || fail "no objects for $first"

n=0
while IFS= read -r o; do
	rel=${o#"$x/pkg/$first/"}; rel=${rel%.o}
	h=$x/include/$rel.h; s=$x/include/$rel.snd
	if [ ! -f "$h" ]; then fail "pkg/$first/$rel.o has no C header include/$rel.h"
	else
		cc -fsyntax-only -x c "$h" 2>"$work/cc.err" || fail "include/$rel.h does not parse: $(head -1 "$work/cc.err")"
	fi
	if [ ! -f "$s" ]; then fail "pkg/$first/$rel.o has no Sond header include/$rel.snd"
	else
		"$sondc" --entry-info "$s" >/dev/null 2>"$work/s.err" || fail "include/$rel.snd does not parse: $(head -1 "$work/s.err")"
	fi
	n=$((n + 1))
done < <(find "$x/pkg/$first" -name '*.o' -type f | sort)
echo "check-lib: $n module(s) of $first checked, $(find "$x/pkg" -name '*.o' | wc -l) object(s) in all"
exit $bad

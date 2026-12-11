#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# sondc-diff.sh SONDC_A SONDC_B [PATH...]
#
# Differential test of two Sond compilers (RFC-0020 §5). Every .snd file under the given paths
# (default: lib examples tests) is compiled by both binaries, and the two results are compared:
# the exit status, the diagnostics on stderr and, when the compile reached the assembler, the
# assembly text itself. Any difference is reported by file; the exit status is 1 when one exists.
#
# How the assembly is caught without touching either compiler: sondc writes `OUT.s` and hands it
# to `cc`, then deletes it. A `cc` shim placed first on PATH copies the `.s` it is given to a
# capture file and creates an empty output, so nothing is linked and the text is kept. The build
# cache lives under $HOME/.cache/sond, so every compile runs with a fresh, empty HOME: a cache
# hit would skip the assembler and hide the comparison.
#
# Modes (SONDC_DIFF_MODES, default "plain test"): `plain` compiles every file as a program;
# `test` also compiles, with `--test --coverage`, every file that holds a `test "..."` block,
# which is how `sond test` builds it. Extra flags for both: SONDC_DIFF_FLAGS.
#
# Output: one `DIFF <mode> <file>: <what>` line per difference, then a summary line
#   sondc-diff: compiles=N same=S differ=D seconds=T
# With SONDC_DIFF_KEEP=DIR the per-file results of both sides are left in DIR for inspection.
set -u

[ $# -ge 2 ] || { echo "usage: sondc-diff.sh SONDC_A SONDC_B [PATH...]" >&2; exit 2; }
a=$(readlink -f "$1")
b=$(readlink -f "$2")
shift 2
[ -x "$a" ] || { echo "sondc-diff: not executable: $1" >&2; exit 2; }
[ -x "$b" ] || { echo "sondc-diff: not executable: $2" >&2; exit 2; }
[ $# -gt 0 ] || set -- lib examples tests
modes=${SONDC_DIFF_MODES:-plain test}
flags=${SONDC_DIFF_FLAGS:-}
per_file_timeout=${SONDC_DIFF_TIMEOUT:-300}

work=$(mktemp -d "${TMPDIR:-/tmp}/sondc-diff.XXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
keep=${SONDC_DIFF_KEEP:-}

# The cc shim: keep the .s, fake the link.
mkdir -p "$work/shim"
cat > "$work/shim/cc" <<'EOF'
#!/bin/sh
out=""
prev=""
for x in "$@"; do
	case "$x" in *.s) cp "$x" "$SONDC_DIFF_CAPTURE" ;; esac
	[ "$prev" = "-o" ] && out=$x
	prev=$x
done
[ -n "$out" ] && : > "$out"
exit 0
EOF
chmod +x "$work/shim/cc"
for t in strip x86_64-w64-mingw32-gcc gpasm; do
	printf '#!/bin/sh\nexit 0\n' > "$work/shim/$t"
	chmod +x "$work/shim/$t"
done

# compile SIDE SONDC MODE FILE: leaves $work/SIDE/{status,stdout,stderr,asm}.
compile() {
	c_side=$1 c_bin=$2 c_mode=$3 c_file=$4
	d="$work/$c_side"
	rm -rf "$d" "$work/home" "$work/run"
	mkdir -p "$d" "$work/home" "$work/run"
	: > "$d/asm"
	if [ "$c_mode" = test ]; then mflags="--test --coverage"; else mflags=""; fi
	# shellcheck disable=SC2086 # the flag lists are word lists on purpose
	HOME="$work/home" PATH="$work/shim:$PATH" SONDC_DIFF_CAPTURE="$d/asm" \
		timeout "$per_file_timeout" "$c_bin" "$c_file" $mflags $flags -o "$work/run/out" \
		> "$d/stdout" 2> "$d/stderr" < /dev/null
	echo $? > "$d/status"
}

started=$(date +%s)
n=0 same=0 differ=0
list="$work/files"
find "$@" -name '*.snd' -type f 2>/dev/null | LC_ALL=C sort > "$list"
while IFS= read -r f; do
	for mode in $modes; do
		if [ "$mode" = test ] && ! grep -q '^[[:space:]]*test[[:space:]]*"' "$f"; then
			continue
		fi
		n=$((n + 1))
		compile A "$a" "$mode" "$f"
		compile B "$b" "$mode" "$f"
		what=""
		cmp -s "$work/A/status" "$work/B/status" || what="exit $(cat "$work/A/status") vs $(cat "$work/B/status")"
		cmp -s "$work/A/stderr" "$work/B/stderr" || what="${what:+$what, }errors differ"
		cmp -s "$work/A/stdout" "$work/B/stdout" || what="${what:+$what, }stdout differs"
		cmp -s "$work/A/asm" "$work/B/asm" || what="${what:+$what, }assembly differs"
		if [ -z "$what" ]; then
			same=$((same + 1))
		else
			differ=$((differ + 1))
			echo "DIFF $mode $f: $what"
			if [ -n "$keep" ]; then
				k="$keep/$(echo "$mode/$f" | tr '/' '_')"
				mkdir -p "$k"
				cp -r "$work/A" "$k/A"
				cp -r "$work/B" "$k/B"
			fi
		fi
	done
done < "$list"
echo "sondc-diff: compiles=$n same=$same differ=$differ seconds=$(( $(date +%s) - started ))"
[ "$differ" -eq 0 ]

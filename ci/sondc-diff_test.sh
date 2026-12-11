#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Tests ci/sondc-diff.sh against fake compilers whose behaviour is known: two identical
# compilers agree, a different assembly or a different diagnostic is reported by file, `--test`
# compiles happen only for files with test blocks, and the build cache cannot hide a difference.
set -u
here=$(cd "$(dirname "$0")" && pwd)
diff_sh="$here/sondc-diff.sh"
t=$(mktemp -d "${TMPDIR:-/tmp}/sondc-diff-test.XXXXXX")
trap 'rm -rf "$t"' EXIT
fails=0
check() { # check NAME CONDITION...
	name=$1; shift
	if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi
}

mkdir -p "$t/corpus/sub"
printf 'fn main() -> i64 { 0 }\n' > "$t/corpus/one.snd"
printf 'fn main() -> i64 { 2 }\n' > "$t/corpus/sub/two.snd"
printf 'fn main() -> i64 { x }\n' > "$t/corpus/bad.snd"
printf 'fn f() -> i64 { 1 }\ntest "f" { f() }\n' > "$t/corpus/withtest.snd"
printf 'not a sond file\n' > "$t/corpus/readme.txt"

# A fake sondc with the real one's interface: SRC [flags] -o OUT; writes OUT.s, calls cc, removes it.
# VARIANT=b changes the assembly of two.snd and the diagnostic of bad.snd.
# VARIANT=cache emits a different assembly when its own cache marker already exists in $HOME.
mkfake() { # mkfake PATH VARIANT
	cat > "$1" <<EOF
#!/bin/sh
src=\$1; shift
out=""; prev=""; test_mode=no
for x in "\$@"; do [ "\$prev" = "-o" ] && out=\$x; [ "\$x" = "--test" ] && test_mode=yes; prev=\$x; done
variant=$2
case "\$src" in
*bad.snd)
	if [ \$variant = b ]; then echo "sondc: \$src: undefined variable x (b)" >&2
	else echo "sondc: \$src: undefined variable x" >&2; fi
	exit 1 ;;
esac
asm="# \$(basename "\$src") test=\$test_mode"
[ \$variant = b ] && case "\$src" in *two.snd) asm="\$asm changed" ;; esac
if [ \$variant = cache ]; then
	[ -e "\$HOME/.cache/sond/marker" ] && asm="\$asm from-cache"
	mkdir -p "\$HOME/.cache/sond" && : > "\$HOME/.cache/sond/marker"
fi
echo "\$asm" > "\$out.s"
cc "\$out.s" -o "\$out" || exit 1
rm -f "\$out.s"
echo "sondc: wrote native x86-64 binary \\\`\$out\\\`"
EOF
	chmod +x "$1"
}
mkfake "$t/sondc-a" a
mkfake "$t/sondc-a2" a
mkfake "$t/sondc-b" b
mkfake "$t/sondc-cache" cache

cd "$t/corpus" || exit 1
"$diff_sh" "$t/sondc-a" "$t/sondc-a2" . > "$t/same.out" 2>&1
same_status=$?
check "identical compilers agree (exit 0)" [ $same_status -eq 0 ]
check "every .snd once plain, the test file once more" grep -q 'compiles=5 same=5 differ=0' "$t/same.out"
check "no DIFF line when they agree" sh -c "! grep -q '^DIFF' '$t/same.out'"

"$diff_sh" "$t/sondc-a" "$t/sondc-b" . > "$t/differ.out" 2>&1
differ_status=$?
check "a difference fails the run (exit 1)" [ $differ_status -eq 1 ]
check "the changed assembly is named" grep -q '^DIFF plain ./sub/two.snd: assembly differs' "$t/differ.out"
check "the changed diagnostic is named" grep -q '^DIFF plain ./bad.snd: errors differ' "$t/differ.out"
check "the summary counts both" grep -q 'compiles=5 same=3 differ=2' "$t/differ.out"

SONDC_DIFF_MODES=plain "$diff_sh" "$t/sondc-a" "$t/sondc-a2" . > "$t/plain.out" 2>&1
check "SONDC_DIFF_MODES=plain skips the --test compiles" grep -q 'compiles=4 ' "$t/plain.out"

"$diff_sh" "$t/sondc-cache" "$t/sondc-cache" . > "$t/cache.out" 2>&1
check "each compile starts with an empty HOME, so no cache can answer" grep -q 'differ=0' "$t/cache.out"

mkdir -p "$t/keep"
SONDC_DIFF_KEEP="$t/keep" "$diff_sh" "$t/sondc-a" "$t/sondc-b" . > /dev/null 2>&1
check "SONDC_DIFF_KEEP leaves both sides of a difference" [ -f "$t/keep/plain_._sub_two.snd/B/asm" ]
check "the kept assembly is the one the compiler wrote" grep -q 'two.snd test=no changed' "$t/keep/plain_._sub_two.snd/B/asm"

"$diff_sh" "$t/sondc-a" > /dev/null 2>&1
check "fewer than two compilers is a usage error (exit 2)" [ $? -eq 2 ]

echo "sondc-diff_test: failures=$fails"
[ $fails -eq 0 ]

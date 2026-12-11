#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Check that tools/build-docs.sh produces a Sond.md that fits its byte budget AND still carries
# what a programmer needs: every arithmetic intrinsic with its signature, the feature-flag syntax
# and its typo errors, and the raw-memory / value-vs-pointer directives.
#
# The bundle is written to a scratch directory (SOND_MD_OUT), never to ~/.local/share/sond.
set -euo pipefail
REPO="$(cd "$(dirname "$0")/.." && pwd)"
SCRATCH="$(mktemp -d)"
trap 'rm -rf "$SCRATCH"' EXIT
OUT="$SCRATCH/Sond.md"

fail=0
check() { # check <description> <fixed string>
    if grep -qF -- "$2" "$OUT"; then
        printf 'ok   %s\n' "$1"
    else
        printf 'FAIL %s: missing %s\n' "$1" "$2"
        fail=1
    fi
}

if ! SOND_MD_OUT="$OUT" "$REPO/tools/build-docs.sh"; then
    echo "FAIL build-docs.sh did not produce a bundle within its budget"
    exit 1
fi
echo "ok   bundle fits the budget ($(wc -c <"$OUT") bytes)"

for sig in 'mulhi_u64(a, b)' 'mulhi_i64(a, b)' 'mullo_u64(a, b)' 'mullo_i64(a, b)' \
           'rotl64(x, n)' 'rotr64(x, n)' 'rotl32(x, n)' 'rotr32(x, n)' \
           'bswap64(x)' 'bswap32(x)' 'bswap16(x)' 'clz64(x)' 'ctz64(x)' 'popcount64(x)' \
           'addc_u64(a, b, c)' 'subb_u64(a, b, c)'; do
    check "intrinsic $sig" "$sig"
done
check "clz64/ctz64 give 64 for zero" '64 for `x == 0`'
check "multi-word add idiom" 'c = addc_u64(a, b, c)'

check "feature declaration" 'feature premium;'
check "feature gate" '#[feature(premium)]'
check "negated feature gate" '#[feature(!premium)]'
check "command-line flag" '--feature='
check "undeclared gate is an error" 'no `feature NAME;` declares'
check "undeclared --feature is an error" 'for a feature nothing declares'

check "SIMD vector types" 'u32x4_splat(x)'
check "AVX2 dispatch" 'if cpu_has_avx2() {..}'

check "raw memory directive" '⛔ Raw memory is the LAST resort'
check "value vs pointer structs" 'Value vs pointer'
check "pointer to the full reference" 'docs/implemented-language-surface.md'

[ "$fail" -eq 0 ] && echo "build-docs: all checks passed" || exit 1

#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# RFC-0022 (money and transactions) on the build host (in a debian:trixie container): builds the compiler,
# proves each new stdlib test red without its module and green with it, runs the RFC-0022 compiler
# tests one file at a time, then the whole cargo suite and every stdlib _test.snd for regressions.
# MONEY_TX_QUICK=1 in ci/money-tx-quick stops after the RFC-0022 files.
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils python3 >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
root=$(pwd)
quick=0
[ -f ci/money-tx-quick ] && quick=1
cd compiler && cargo build -q --release 2>&1 | grep -E "^error" -A12 | head -120
[ -x target/release/sond ] || { echo "BUILD red"; exit 1; }
echo "BUILD green"
cd "$root"
sond=./compiler/target/release/sond

# probes (sond test): a 3-word struct returned by value, and a 2-word struct-returning call
# passed straight into a by-value struct parameter, each against the same value taken into a
# local first. Each test reports on its own.
probe=lib/any
cat > "$probe/struct_probe_test.snd" <<'SND'
include "x86_64/linux/testing.snd"
struct Three { a: i64, b: i64, c: i64 }
struct Two { value: i64, err: i64 }
fn mk3(x: i64) -> Three { Three { a: x, b: x + 1, c: x + 2 } }
fn mk2(x: i64) -> Two { Two { value: x, err: 0 } }
fn value_of(r: Two) -> i64 {
    if r.err != 0 { return -1 }
    r.value
}
fn via_return(x: i64) -> i64 { return value_of(mk2(x)) }
test "three-word struct returned by value, taken into a local" {
    let t = mk3(5)
    assert_eq(t.a, 5)
    assert_eq(t.b, 6)
    assert_eq(t.c, 7)
}
test "two-word struct call passed straight as a by-value argument" {
    assert_eq(value_of(mk2(5)), 5)
}
test "two-word struct call passed through a local first" {
    let r = mk2(5)
    assert_eq(value_of(r), 5)
}
test "two-word struct call as an argument inside an early return" {
    assert_eq(via_return(5), 5)
}
SND
echo "=== PROBE struct by value"
timeout 120 $sond test "$probe/struct_probe_test.snd" 2>&1 | grep -E "^test |test\(s\)|sondc:" | head -12
rm -f "$probe/struct_probe_test.snd"

# red first: each module moved away, its test must fail; then put back, it must pass
for pair in decimal money; do
	t=lib/any/${pair}_test.snd
	m=lib/any/${pair}.snd
	[ -f "$t" ] || continue
	if [ -f "$m" ]; then
		mv "$m" "$m.away"
		if timeout 300 $sond test "$t" >/dev/null 2>&1; then echo "RED-CHECK $t: passed WITHOUT $m (wrong)"; else echo "RED-CHECK $t: red without $m (expected)"; fi
		mv "$m.away" "$m"
	fi
	echo "=== sond test $t"
	timeout 300 $sond test "$t" 2>&1 | tail -60
done

cd compiler
echo "=== cargo test --lib money"
timeout 900 cargo test -q --release --lib money 2>&1 | grep -E "^test |test result|panicked|^error" | tail -30
for f in money_type transaction_syntax; do
	[ -f tests/$f.rs ] || continue
	echo "=== cargo test --test $f"
	timeout 900 cargo test -q --release --test $f 2>&1 | grep -vE "^\s*$" | tail -80
	echo "=== cargo test --test $f -- --ignored (RFC-0022 phase 2, expected red)"
	timeout 900 cargo test -q --release --test $f -- --ignored 2>&1 | grep -E "^test |test result" | tail -40
done
[ $quick -eq 1 ] && exit 0

echo "=== full cargo test"
timeout 3000 cargo test --release --no-fail-fast 2>&1 | grep -E "^test result|FAILED|^error" | head -200
cd "$root"
g=0; r=0
for t in $(find lib -name "*_test.snd" | sort); do
	if out=$(timeout 300 $sond test "$t" 2>&1); then g=$((g+1)); else r=$((r+1)); echo "FAIL $t: $(echo "$out" | tail -3 | tr '\n' ' ' | cut -c1-300)"; fi
done
echo "STDLIB green=$g red=$r"

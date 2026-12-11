#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Builds the Sond engine and traces it serving one request (strace -f, curl over the unix socket),
# to see what it reads, what it writes and how it ends. A diagnostic, not a gate: exit 0 always.
# usage (from the repository root, in a debian:trixie container): ./ci/engine-trace.sh
set -u
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq >/dev/null
apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils strace gdb >/dev/null
curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
. "$HOME/.cargo/env"
(cd compiler && cargo build -q --release 2>&1 | grep -v "^warning" | tail -5)
sondc=./compiler/target/release/sondc
dir=/run/sond-engine-trace
rm -rf "$dir" && mkdir -m 0700 "$dir"
timeout 300 "$sondc" engine/sond-engine.snd -o "$dir/sond-engine" 2>&1 | grep -v "^warning\|^ *|\|^ *-->\|^ *= " | tail -5
echo "--- crash repro variants"
timeout -k 10 300 ./compiler/target/release/sond test lib/any/cloud/engine/read_request_crash_repro_test.snd </dev/null > "$dir/t.out" 2>&1
grep -E "variant|failed|FAIL|PASS" "$dir/t.out" | head -30
echo "--- symbols in the engine binary: $(nm "$dir/sond-engine" 2>/dev/null | wc -l)"
echo "--- engine_serve_one, whole"
objdump -d --no-show-raw-insn "$dir/sond-engine" | awk '/<engine_serve_one>:/,/^$/' | grep -E "r13|call|ret|>:" | head -60
echo "--- functions that write r13: saves, restores, rets (a ret without a restore before it leaks r13)"
objdump -d --no-show-raw-insn "$dir/sond-engine" | awk '
	function out() { if (fn != "" && w) printf "%s saves=%d restores=%d rets=%d\n", fn, sv, rs, rt }
	/^[0-9a-f]+ <.*>:$/ { out(); fn=$2; w=0; sv=0; rs=0; rt=0; next }
	/mov +%r13,-0x[0-9a-f]+\(%rbp\)/ || /push +%r13/ { sv++ }
	/mov +-0x[0-9a-f]+\(%rbp\),%r13/ || /pop +%r13/ { rs++ }
	/,%r13$/ { w=1 }
	/\tret/ { rt++ }
	END { out() }' | awk '{ split($3,a,"="); split($4,b,"="); if (a[2]+0 < b[2]+0) print }' | head -40
echo "--- engine_header and h1_find_crlfcrlf, r13 and ret lines"
objdump -d --no-show-raw-insn "$dir/sond-engine" | awk '/<(engine_header|h1_find_crlfcrlf)>:/,/^$/' | grep -E "r13|ret|>:|jmp" | head -30
echo "--- gdb: r13 after each call in engine_serve_one (prologue sets it to a frame address)"
( i=0; while [ ! -S "$dir/h.sock" ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done
  timeout 10 curl -sS --unix-socket "$dir/h.sock" http://docker/_ping >/dev/null 2>&1 ) &
: > "$dir/r13.gdb"
for off in 0x1f 0x67 0x74 0x7e 0x91 0xbb; do
	printf 'break *(engine_serve_one+%s)\ncommands\nsilent\nprintf "serve_one+%s r13=%%#lx rbp=%%#lx\\n", $r13, $rbp\ncontinue\nend\n' "$off" "$off" >> "$dir/r13.gdb"
done
echo "continue" >> "$dir/r13.gdb"
timeout 60 gdb -q -batch -ex starti -x "$dir/r13.gdb" --args "$dir/sond-engine" "$dir/h.sock" 2>&1 | grep -E "serve_one\+|SIGSEGV|rror" | head -20
wait
echo "--- gdb: the engine serving one /_ping"
( i=0; while [ ! -S "$dir/g.sock" ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done
  timeout 10 curl -sS --unix-socket "$dir/g.sock" http://docker/_ping >/dev/null 2>&1 ) &
timeout 60 gdb -q -batch -ex run -ex bt -ex "info registers" -ex "x/16i \$pc" \
	-ex "disassemble \$pc-96,\$pc+8" --args "$dir/sond-engine" "$dir/g.sock" 2>&1 | tail -90
wait
strace -f -tt -s 200 -o "$dir/strace.log" "$dir/sond-engine" "$dir/e.sock" &
spid=$!
i=0; while [ ! -S "$dir/e.sock" ] && [ $i -lt 50 ]; do sleep 0.1; i=$((i+1)); done
for path in /_ping /version /containers/json; do
	echo "--- curl $path"
	timeout 10 curl -sS -v --unix-socket "$dir/e.sock" "http://docker$path" 2>&1 | head -30
	echo "[curl exit $?]"
done
sleep 0.5
kill "$spid" 2>/dev/null; wait "$spid" 2>/dev/null
echo "--- strace (first 120 lines after listen)"
sed -n '/listen(/,$p' "$dir/strace.log" | head -120
exit 0

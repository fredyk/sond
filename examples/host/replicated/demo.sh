#!/bin/bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Demo of RFC-0018: three replicas of the key-value server on localhost, a write, the kill of the
# leader (the replica that answers on the client port 9200), and a read that shows the state survived.
#
#   examples/host/replicated/demo.sh [SONDC]
#
# Needs bash-compatible /dev/tcp (bash), ss (iproute2) to find the leader, and a built sondc.
set -eu
REPO=$(cd "$(dirname "$0")/../../.." && pwd)
SONDC=${1:-$REPO/compiler/target/release/sondc}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/sond-demo.XXXXXX")
CLIENT=9200
LIST=127.0.0.1:7401,127.0.0.1:7402,127.0.0.1:7403

"$SONDC" "$REPO/examples/host/replicated/key_value.snd" --replicas="$LIST" -o "$WORK/replica"

PIDS=""
start() {
    mkdir -p "$WORK/r$1"
    SOND_REPLICA_ID=$1 SOND_REPLICA_DIR="$WORK/r$1" "$WORK/replica" >"$WORK/replica-$1.log" 2>&1 &
    PIDS="$PIDS $!"
    eval "PID_$1=$!"
}
cleanup() { for p in $PIDS; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT

start 0; start 1; start 2

# One request on the client port, answered by the leader; retried while the election runs.
ask() {
    i=0
    while [ $i -lt 100 ]; do
        if { exec 3<>/dev/tcp/127.0.0.1/$CLIENT; } 2>/dev/null; then
            printf '%s\n' "$1" >&3
            timeout 5 cat <&3 || true
            exec 3<&- 3>&-
            return 0
        fi
        i=$((i + 1))
        sleep 0.1
    done
    echo "no leader answered on port $CLIENT" >&2
    return 1
}

echo "set colour blue -> $(ask 'set colour blue')"
echo "get colour      -> $(ask 'get colour')"

# The leader is the process that listens on the client port.
LEADER=$(ss -ltnpH "sport = :$CLIENT" | sed -n 's/.*pid=\([0-9]*\).*/\1/p' | head -n 1)
for id in 0 1 2; do
    eval "p=\$PID_$id"
    if [ "$p" = "$LEADER" ]; then
        echo "killing the leader: replica $id (pid $LEADER)"
        kill -9 "$LEADER"
        LEADER_ID=$id
    fi
done
PIDS=$(echo "$PIDS" | tr ' ' '\n' | grep -v "^$LEADER\$" | tr '\n' ' ')

echo "get colour after the kill -> $(ask 'get colour')"
echo "set shape round after the kill -> $(ask 'set shape round')"
echo "get shape -> $(ask 'get shape')"
echo "served by the new leader -> $(ask 'served')"

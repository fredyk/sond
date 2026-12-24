#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# RFC-0022 B4: the PostgreSQL driver of the `Tx` port against a real server. Installs and starts
# PostgreSQL inside the CI container (debian), makes the role `sond` (password `sond`, superuser:
# the deadlock test sets deadlock_timeout) and the database `sond_tx`, then runs
# lib/any/db/postgres/tx_pg_test.snd, the examples of RFC-0022 §8 and a deadlock resolved by the
# retry, and lib/any/db/postgres/tx_log_pg_test.snd, the `TxLog` provider of replicated mode.
# Expects the compiler already built (./compiler/target/release/sond); with SOND_BUILD=1 it
# installs the toolchain and builds it first.
set -u
export DEBIAN_FRONTEND=noninteractive
if [ "${SOND_BUILD:-0}" = 1 ]; then
	apt-get update -qq >/dev/null
	apt-get install -y -qq curl ca-certificates gcc libc6-dev binutils >/dev/null
	curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain stable >/dev/null
	. "$HOME/.cargo/env"
	(cd compiler && cargo build -q --release) || { echo "BUILD red"; exit 1; }
fi
sond=./compiler/target/release/sond
[ -x "$sond" ] || { echo "no compiler at $sond"; exit 1; }

apt-get install -y -qq postgresql >/dev/null 2>&1 || { apt-get update -qq >/dev/null; apt-get install -y -qq postgresql >/dev/null; }
bin=$(ls -d /usr/lib/postgresql/*/bin | sort -V | tail -1)
data=$(mktemp -d)
chown postgres "$data"
port=${SOND_PG_PORT:-5432}
echo postgres > "$data.pw"
chown postgres "$data.pw"
su postgres -c "$bin/initdb -D $data -A scram-sha-256 --pwfile=$data.pw -U postgres" >/dev/null \
	|| { echo "initdb failed"; exit 1; }
su postgres -c "$bin/pg_ctl -D $data -o '-p $port -k /tmp -c listen_addresses=127.0.0.1' -l $data/log -w start" >/dev/null \
	|| { echo "PostgreSQL did not start"; cat "$data/log"; exit 1; }
PGPASSWORD=postgres "$bin/psql" -h 127.0.0.1 -p "$port" -U postgres -q -c "create role sond login superuser password 'sond'" -c "create database sond_tx owner sond" \
	|| { echo "could not make the role and the database"; exit 1; }

export SOND_PG_PORT=$port
rc=0
for t in lib/any/db/postgres/tx_pg_test.snd lib/any/db/postgres/tx_log_pg_test.snd; do
	echo "=== sond test $t"
	timeout 600 $sond test "$t" >"$data/test.out" 2>&1 || rc=1
	tail -40 "$data/test.out"
done
su postgres -c "$bin/pg_ctl -D $data -m fast stop" >/dev/null
exit $rc

# What Bitcoin Core's tests teach a language with money in it

Bitcoin Core has guarded real money in public since 2009. Its test suites encode the
bugs that cost, or could have cost, money: coins created from nothing, coins spent twice, coins
destroyed by a crash, a signature that authorizes more than it says. This document lists what
was brought into Sond from those suites (Bitcoin Core `v32.1`, commit
`f0de87f040621468b956f01f526a43a010310501`, MIT; data only, see
`tests/vectors/bitcoin/SOURCE.md`), what is still waiting for a primitive, and at most seven
proposals for the language, each tied to RFC-0022 (`money<C>` and transactions) or RFC-0023 (`decimal<P,S>` and business
computing). It cross-references both RFCs and edits neither.

## 1. Inventory

Priority: P1 guards against creating, losing or double-spending money; P2 is the hashing and
signing that authorizes a spend; P3 is time, limits and durability.

| Capability | Bitcoin Core source | Vectors | Sond file | Before | Priority |
|---|---|---|---|---|---|
| Amount range, checked sums, fee rate, money text, subsidy | `consensus/amount.h`, `policy/feerate.cpp`, `util/moneystr.cpp`, `test/amount_tests.cpp`, `test/util_tests.cpp` (ParseMoney), `validation.cpp` (GetBlockSubsidy) | hand-ported cases | `lib/any/ledger_amount.snd` | `money.snd`/`decimal.snd` (RFC-0022), no supply range | P1 |
| Value conservation, coinbase maturity, fee range, the 2018 duplicate input | `consensus/tx_check.cpp`, `consensus/tx_verify.cpp` (CheckTxInputs), `test/data/tx_invalid.json` | model tests | `lib/any/ledger_utxo.snd` | nothing | P1 |
| Reorg: undo a block exactly | `validation.cpp` (DisconnectBlock, ApplyTxInUndo) | model tests | `lib/any/ledger_reorg.snd` | nothing | P1 |
| Random honest blocks, attacks and reorgs against a reference sum | `test/fuzz/coins_view.cpp`, `test/coins_tests.cpp` (in spirit) | property test | `lib/any/ledger_property_test.snd` | nothing | P1 |
| Transaction decoding, CheckTransaction | `primitives/transaction.h`, `serialize.h`, `test/data/tx_valid.json`, `tx_invalid.json` | 214 | `lib/any/ledger_tx.snd` | nothing | P1 |
| Merkle root with the CVE-2012-2459 mutation flag, block decoding, weight | `consensus/merkle.cpp`, `test/data/blockfilters.json` | 10 blocks | `lib/any/ledger_merkle.snd` | `sha256.snd` | P2 |
| SHA-256, SHA-512, HMAC-SHA256, SipHash-2-4 | `test/crypto_tests.cpp`, `test/data/siphash.json` | 11 + 11 + 9 + 146 | `lib/any/hash_vectors_test.snd` | all four exist | P2 |
| RIPEMD-160, SHA-1, HMAC-SHA512 | `test/crypto_tests.cpp` | 10 + 10 + 9 | waiting | missing | P2 |
| Legacy signature hash | `script/interpreter.cpp` (SignatureHash), `test/data/sighash.json` | 500 | `lib/any/ledger_sighash.snd` | nothing | P2 |
| Script interpreter, ECDSA and Schnorr over secp256k1 | `test/data/script_tests.json` | 1237 | waiting | missing | P2 |
| Addresses: base58check, bech32/bech32m | `test/data/key_io_valid.json`, `key_io_invalid.json`, `base58_encode_decode.json` | 70 + 70 + 21 | waiting | missing | P2 |
| Taproot signature message (BIP341) | `test/data/bip341_wallet_vectors.json` | 7 | waiting | missing | P2 |
| Absolute and relative lock times, median time past, header time bounds | `consensus/tx_verify.cpp`, `chain.h`, `validation.cpp`, `test/miner_tests.cpp` | model tests | `lib/any/ledger_locktime.snd` | nothing | P3 |
| Size and weight limits, CompactSize | `consensus/consensus.h`, `serialize.h` | in the tx and block tests | `lib/any/ledger_tx.snd`, `ledger_merkle.snd` | nothing | P3 |
| Crash during a chainstate flush | `txdb.cpp` (BatchWrite), `test/functional/feature_dbcrash.py` | fault injection | `lib/any/ledger_flush.snd` | nothing | P3 |

The vectors are read from generated string tables (`tests/vectors/bitcoin/gen/`, written and
checked by `tools/bitcoin-vectors.py`), so no test needs a JSON parser. A test that needs a
missing primitive lives in `tests/vectors/bitcoin/waiting/` and is included only with
`--feature=waiting_for_<primitive>`: it is written against the vectors today and compiles the day
the primitive lands.

## 2. Missing primitives

Size estimates are in lines of Sond, by analogy with code already in `lib/`; they are estimates,
not measurements.

| Primitive | Unblocks | Analogy | Estimate |
|---|---|---|---|
| RIPEMD-160 | P2PKH/P2SH addresses, `OP_HASH160`, 10 hash vectors | `sha256.snd` (178 lines) | 200 to 250 |
| SHA-1 | `OP_SHA1`, 10 hash vectors | `sha256.snd` | 120 to 150 |
| HMAC-SHA512 | BIP32 key derivation, 9 hash vectors | `hkdf-sha256.snd` over `sha512.snd` | 60 to 80 |
| base58check | legacy addresses, 21 + part of 140 vectors | none; big-number division by 58 over bytes | 120 to 160 |
| bech32 / bech32m | segwit and taproot addresses, part of 140 vectors | none; a BCH checksum over 5-bit groups | 200 to 250 |
| secp256k1 field, group and scalar, ECDSA verify | every signature check | `ec/p256.snd` (496 lines) plus `ecdsa-sign.snd` | 600 to 900 |
| BIP340 Schnorr verify and tagged hashes | taproot key path | `ed25519-verify.snd` | 150 to 250 |
| Script interpreter (legacy, P2SH, segwit v0, tapscript) | 1237 script vectors | Bitcoin Core's `interpreter.cpp` is 2225 lines of C++ | 2000 to 3000 |
| BIP143 and BIP341 signature messages | segwit and taproot signing | `ledger_sighash.snd` | 150 to 250 |

Constant-time arithmetic is a requirement for the signing half of secp256k1 and not for the
verifying half that these vectors exercise.

## 3. Proposals for the language

Seven at most. Each says what Bitcoin learned, where it bites Sond today, and a recommendation.

### P1. Land the overflow trap of RFC-0022 §3.4 before anyone writes a ledger with it

Bitcoin Core `consensus/tx_check.cpp` checks every output against `MAX_MONEY` and the running
total after each addition, with the comment "Check for negative or overflow output values (see
CVE-2010-5139)". That bug was a sum of outputs that wrapped. In the first phase of RFC-0022 the
operators on `money<C>` wrapped: two `money<EUR>` amounts could add to a negative one, which is
that bug class. `lib/any/ledger_amount.snd` avoids it by never using `+` on
amounts (`amount_add` returns `SumOutOfRange`), and `ledger_utxo.snd` checks the running sum.

**Recommendation: adopt.** Done: phase A1b (RFC-0022 §3.4) makes `+`, `-`, `*` and unary `-` on
`money<C>` trap on overflow.

### P2. A declared value range on a currency

`MAX_MONEY` is not the supply; Bitcoin Core's comment calls it "a sanity check" that is
consensus-critical. Every amount and every partial sum is checked against `[0, MAX_MONEY]`, which
is much tighter than i64 and catches a wrong unit (sat vs BTC) or a corrupted value long before
an i64 overflow would. RFC-0022 has the i64 bound only.

**Recommendation: adopt in RFC-0022 phase 2 as an optional bound,** e.g.
`money<BTC, 0..=21000000.00000000>`, checked where the trap of P1 is checked, with the bound
visible in the type so a public function's header shows it. Without a declared bound nothing
changes.

### P3. Currencies outside ISO 4217, declared with their exponent

RFC-0022 §2.1 refuses a code missing from its table (E2208), on purpose: a wrong exponent
multiplies every amount by a power of ten. Bitcoin's unit has 8 decimals and no ISO code; loyalty
points, carbon credits and in-house tokens are in the same position. Today they cannot be a
`money<C>` at all, so they fall back to `i64`, which loses every rule of RFC-0022.

**Recommendation: adopt** a module-level declaration such as `currency BTC = 8;`, refused if it
shadows an ISO code or if two modules declare the same code with different exponents. The table
stays closed to guessing; a declaration is explicit and greppable.

### P4. Conservation stated once, on the transaction

Every Bitcoin transaction must satisfy inputs >= outputs, with the difference (the fee) itself in
range; `CheckTxInputs` checks this in a fixed order (missing input, premature coinbase spend, input
range, inputs below outputs, fee range), and `ledger_utxo_test.snd` checks that order against
crafted transactions. RFC-0022 §7.4 already offers `ensures { balanced(tx) }` at commit.

**Recommendation: adopt as a library predicate, not new syntax:** `money_conserves(inputs,
outputs, fee_out)` in `money.snd`, built on the checked core, used in `ensures`, plus a
conformance property test in the shape of `ledger_property_test.snd` (random valid operations,
random attacks, the total compared to an independent reference after every step).

### P5. A spendable thing is consumed at most once

CVE-2018-17144 was a transaction that named the same coin twice; Bitcoin Core's comment says
the missing check leads to "either a crash or an inflation bug, depending on the implementation
of the underlying coins database". The check is a set of outpoints per transaction. In a language,
the same property is a value that can be moved but not copied. Sond already tracks lifetimes for
arena memory and RFC-0022 §7.3 for row locks.

**Recommendation: design only, not now.** A `once` value kind (moved on use, a second use is a
compile error) would make double use of a coin, a payment token or an idempotency key a type
error. It is a large change to the checker; until there is a second use case, the library check
plus the vector tests are enough.

### P6. One canonical encoding for anything that is hashed or signed

Bitcoin refuses non-canonical CompactSize encodings and a witness flag with no witness data
(`ledger_tx_test.snd` covers both), because two encodings of one transaction mean two hashes for
one payment. RFC-0022 §3.6 parses `"12.3"` and `"12.300"` as the same amount, which is right for
input and wrong for anything hashed: an invoice hash chain or a signed statement must hash
exactly one text per amount.

**Recommendation: adopt** `dec_parse_canonical` in `decimal.snd` (accepts only what `dec_format`
writes) and state in RFC-0022 §3.6 that hashed or signed documents use `dec_format` and
`dec_parse_canonical`.

### P7. The keyed-file write-ahead log of RFC-0023 §5.6 adopts the deterministic crash harness

Bitcoin Core marks a flush in progress before writing coins and records the new best block last
(`txdb.cpp`), and `feature_dbcrash.py` kills the node during flushes. `ledger_flush_test.snd`
turns that into a deterministic test: a simulated disk that loses power after write n, for every
n; a second cut during recovery; one flipped bit at every byte of the log; and a negative control
(the same flush without a log) that must tear, which proves the harness can see the bug.
RFC-0023 §5.6 plans "SIGKILL a writer at random points", which samples the cuts instead of trying
each one.

**Recommendation: adopt** the harness shape for `keyfile.snd`: every write is a cut point, every
recovery write is a cut point, every log byte is a flip point, and a no-log negative control runs
in the same file.

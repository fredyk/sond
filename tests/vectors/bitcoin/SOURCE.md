# Bitcoin Core test vectors: source and changes

Everything in this directory except `gen/` and this file is test data taken from Bitcoin Core,
which is MIT licensed (Copyright (c) The Bitcoin Core developers; full text in `LICENSE` here).
Only data was taken. No C++ was copied: the logic each vector checks is written again in Sond, in
the files listed under "Used by".

- Repository: https://github.com/bitcoin/bitcoin
- Tag: `v32.1`
- Commit: `f0de87f040621468b956f01f526a43a010310501`
- Imported: 2026-12-12

## Files

| file here | original path at that commit | changed | used by |
|---|---|---|---|
| `tx_valid.json` | `src/test/data/tx_valid.json` | no | `lib/any/ledger_tx_test.snd` |
| `tx_invalid.json` | `src/test/data/tx_invalid.json` | no | `lib/any/ledger_tx_test.snd` |
| `sighash.json` | `src/test/data/sighash.json` | no | `lib/any/ledger_sighash_test.snd` |
| `siphash.json` | `src/test/data/siphash.json` | no | `lib/any/hash_vectors_test.snd` |
| `blockfilters.json` | `src/test/data/blockfilters.json` | no | `lib/any/ledger_merkle_test.snd` |
| `script_tests.json` | `src/test/data/script_tests.json` | no | `lib/any/ledger_signature_vectors_test.snd` (waiting) |
| `key_io_valid.json` | `src/test/data/key_io_valid.json` | no | `lib/any/ledger_signature_vectors_test.snd` (waiting) |
| `key_io_invalid.json` | `src/test/data/key_io_invalid.json` | no | `lib/any/ledger_signature_vectors_test.snd` (waiting) |
| `base58_encode_decode.json` | `src/test/data/base58_encode_decode.json` | no | `lib/any/ledger_signature_vectors_test.snd` (waiting) |
| `bip341_wallet_vectors.json` | `src/test/data/bip341_wallet_vectors.json` | no | `lib/any/ledger_signature_vectors_test.snd` (waiting) |
| `crypto_hashes.json` | extracted from `src/test/crypto_tests.cpp` | yes, see below | `lib/any/hash_vectors_test.snd` |

`crypto_hashes.json` is not a file of Bitcoin Core. It holds the string literals of the
`TestSHA256`, `TestSHA512`, `TestSHA1`, `TestRIPEMD160`, `TestHMACSHA256` and `TestHMACSHA512`
calls in `src/test/crypto_tests.cpp` at the commit above (60 vectors), written as JSON by
`tools/bitcoin-vectors.py --extract-crypto`. Inputs are hex; `std::string(1000000, 'a')` became
`{"repeat": 97, "count": 1000000}` and the `test1` string (`LongTestString()`, 200000 rounds of
five bytes `i, i>>4, i>>8, i>>12, i>>16`) became `{"long_test_string": 200000}`. Every digest was
checked against Python's `hashlib`/`hmac` when the file was written: 60 of 60 agree. The HMAC
cases 1 to 4, 6 and 7 are the test cases of RFC 4231 (IETF Trust, Revised BSD license), as
Bitcoin Core's comment says.

## Generated tables (`gen/`)

`gen/*.snd` are written by `tools/bitcoin-vectors.py` from the JSON files above, so a Sond test
needs no JSON parser: one string constant per data set, records split by `;`, fields by `,`,
text that could hold either (script ASM, addresses) hex-encoded. The first field of each record
is the vector's index in its JSON file. `tools/bitcoin-vectors.py --check` fails when a table is
stale. They carry the same MIT license as the data they encode.

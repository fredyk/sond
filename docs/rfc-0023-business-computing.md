# RFC-0023: Business computing from birth: everything COBOL achieved, in Sond

| Field       | Value |
|-------------|-------|
| RFC         | 0023 |
| Status      | Phase 1 done (gap analysis, design, `lib/any/decimal_field.snd`); phase 2 core DONE: `decimal<P,S>` type, literals, `+ - *`, comparisons, E2301..E2306, `decimal_units`/`decimal_from_units` in `compiler/src/fixed.rs`, `decimal_type.rs` green; `narrow`, `rescale`, `div`, `mul` with `else size_error { .. }` DONE (E2307 when the handler is left out; `dec_narrow` in `decimal_field.snd`); `--explain=decimal` DONE (`compiler/src/explain.rs`); `RoundExact` DONE (exact narrowing passes, inexact one runs the size_error handler; test in `decimal_type.rs`); P is capped at 18 (P over 18 is E2301 and there is no i128 type) |
| Date        | 2026-12-12 |
| Authors     | Jhon Magdalena Vila |
| Related     | RFC-0022 (money<C>, rounding, allocation, transactions; owns the decimal core), RFC-0018 (replicated mode), RFC-0012 (bounded integers), RFC-0015 (named invariants), RFC-0011 (effects), RFC-0010 (concurrency), RFC-0006 (package format), `docs/implemented-language-surface.md` |

## 1. Goal

Business computing done right from day one: exact decimal numbers, fixed record layouts, keyed
files, batch processing, reports, auditability, and programs that still build and give the same
answers decades later. COBOL earned its place by getting these right around 1960; most languages
after it treated them as libraries to bolt on, and money ended up in floats.

The rule for this RFC: take every capability COBOL proved over 60 years, keep the capability, and
drop the form when the form was the problem (GO TO, ALTER, global working storage, silent
truncation, verbose syntax).

Status marks: **[implemented]** means a test in this repository runs it (the section says which);
**[red]** means the test is committed and fails on purpose; **[design]** is a commitment with no
code. Statements about COBOL describe the language as standardised (ANSI 1985, ISO 2002 and 2014)
and as IBM Enterprise COBOL documents it; they are background, not claims about Sond and were not
re-checked for this RFC. Every statement about Sond names the file it was checked in.

## 2. One decimal core, two RFCs

RFC-0022 wrote the exact decimal core first: `lib/any/decimal.snd`, with
the eight rounding modes (`enum Rounding`: `RoundHalfEven`, `RoundHalfUp`, `RoundHalfDown`,
`RoundDown`, `RoundUp`, `RoundFloor`, `RoundCeiling`, `RoundExact`), checked `dec_add`, `dec_sub`,
`dec_mul`, `dec_neg`, `dec_muldiv_round` (a 128-bit product divided and rounded once),
`dec_rescale`, `dec_format`, `dec_parse` and the error codes `DEC_OK`, `DEC_OVERFLOW`,
`DEC_DIV_ZERO`, `DEC_INEXACT`, `DEC_BAD_SCALE`, `DEC_BAD_INPUT`.

Ownership:

| Piece | Owner | Where |
|---|---|---|
| Decimal core: units-and-scale arithmetic, rounding modes, error codes, plain text form | RFC-0022 | `lib/any/decimal.snd` |
| `money<C>`, ISO 4217 exponents, allocation, tax, conversion, transactions | RFC-0022 | `lib/any/money.snd`, compiler |
| Declared precision P (the size error), operand and result scales, packed and zoned storage, edited output | RFC-0023 | `lib/any/decimal_field.snd`, later `lib/any/edit.snd` |
| The `decimal<P,S>` type in the compiler | RFC-0023 | compiler, phase 2 |

`money<C>` is, in this model, a `decimal<18, exponent(C)>` with the currency in the type; both lower
to the same core calls, so there is exactly one implementation of rounding in the language.
RFC-0023 adds no rounding mode and no error code: a value that does not fit its declared
precision is `DEC_OVERFLOW`, the same code the core uses for a value that does not fit an i64,
because both mean "the result does not fit its container". Allocation (no unit created or lost)
is RFC-0022's `money_allocate`, with its own property test in `lib/any/money_test.snd`. The
compiler error codes continue RFC-0022's numbering: E2201..E2210 are money, E2301..E2306 are
decimals (section 5.1).

The COBOL names map onto the core's modes:

| COBOL 2014 `ROUNDED MODE` | Core `Rounding` |
|---|---|
| (no ROUNDED: truncation) | `RoundDown` |
| `TRUNCATION` | `RoundDown` |
| `AWAY-FROM-ZERO` | `RoundUp` |
| `NEAREST-AWAY-FROM-ZERO` (plain `ROUNDED`) | `RoundHalfUp` |
| `NEAREST-EVEN` | `RoundHalfEven` |
| `NEAREST-TOWARD-ZERO` | `RoundHalfDown` |
| `TOWARD-GREATER` | `RoundCeiling` |
| `TOWARD-LESSER` | `RoundFloor` |
| `PROHIBITED` | `RoundExact` |

One deliberate difference: COBOL truncates when `ROUNDED` is absent. Sond has no default: a
narrowing without a mode does not compile (section 5.1).

## 3. What Sond has today (verified)

- **Decimal literals compile as `f64`.** `docs/implemented-language-surface.md` says so ("Decimals
  (`10.25`) compile as `f64`, NOT as exact `Money` yet"), and the code agrees:
  `compiler/src/codegen/expr.rs` (`fexpr`, the decimal-literal arm) parses the lexeme with
  `s.parse::<f64>()`. The lexer keeps the raw lexeme in its decimal literal (`compiler/src/lexer.rs`,
  `compiler/src/token.rs`), so the exact digits reach the parser and are lost only in codegen.
- **An exact decimal exists only in the test-time evaluator.** `compiler/src/decimal.rs` (i128
  mantissa and scale, half-up rounding with ties away from zero on both signs, as the library's
  `RoundHalfUp`) is used by `compiler/src/eval.rs`, the tree-walking
  contract oracle; nothing in the driver calls `eval` or `typeck` (no caller outside their own
  tests). `typeck.rs` maps `Money`, `Percent`, `f32` and `f64` to one decimal type.
- **Integer arithmetic wraps silently at run time.** `docs/bootstrap-debt-registry.md` item 3:
  only constant overflow is rejected (`check_constant_overflow` in `compiler/src/check.rs`); the
  full checked-arithmetic flip is blocked on refinement types (RFC-0012 section 6). `wrapping fn`
  marks intended wrapping.
- **No generics, no type aliases, no `record` or `condition` keywords.** The keyword table in
  `compiler/src/lexer.rs` has `struct`, `enum`, `impl`, `match`, `where`, `requires`,
  `ensures`, `invariant`, `effects`, `wrapping`, and no type parameters; `ast::Type` is `Named`,
  `Ptr` or `View`.
- **Structs are one 8-byte word per field** (implemented-language-surface.md, Structs). There is no
  byte-exact or packed layout; bytes are reached through `u8[n]` views and `u8[]` slices.
  `bswap16/32/64` exist as intrinsics, and `mulhi_u64`/`mullo_u64` give 128-bit products.
- **Payloaded enums with exhaustive `match`** work and are returned by value
  (`examples/shared/enums/option.snd`).
- **Refinements**: `where` on parameters (implemented-language-surface.md, Contracts); RFC-0015
  (named invariants) is a draft.
- **Files**: `lib/x86_64/linux/io.snd` has open, read, write, close, remove and `read_file`. There
  is no seek, `pread`/`pwrite`, `fsync`, `rename` or locking wrapper; `syscall-nums.snd` defines
  `SYS_lseek`, `SYS_pread64`, `SYS_pwrite64`, `SYS_fcntl` but no `fsync` or `rename`.
- **Crash-safe storage technique**: the replicated mode's log (RFC-0018
  section 6) writes records with a length, a checksum and fsync, writes `meta` by
  temp-file, fsync, rename and directory fsync, and cuts a torn or corrupt tail on recovery. It is a
  runtime (`compiler/src/replicated.rs`), not a library.
- **Collections**: `lib/x86_64/linux/map.snd` (SipHash map, insertion order), `vec.snd`,
  `bytes.snd`. No sort or merge library: the only sort is an insertion sort private to
  `lib/any/json.snd` (canonical object keys).
- **Text**: `lib/any/strings.snd` (NUL-terminated, i64 addresses, not yet migrated to typed
  pointers), `span.snd`, `words.snd`, `ascii.snd`, `encoding/{hex,base64,base64url,percent}.snd`,
  `bufwriter.snd` (`bw_dec`, integer formatting with a sticky overflow flag). No EBCDIC and no
  UTF-16 conversion library.
- **Dates**: `lib/any/civil.snd` (days since the Unix epoch to the Gregorian date, Hinnant's
  algorithm, exact over i64), `lib/x86_64/linux/time.snd` (clock), `tz.snd` (TZif offsets),
  `rfc3339.snd`. No date-to-days function, no day or month arithmetic API, no business-day
  calendar.
- **SQL**: `lib/any/db/postgres/` (wire protocol, SCRAM, TLS, Simple Query, parameters);
  `params_pg_test.snd` sends `BEGIN`/`ROLLBACK`/`COMMIT` as text. No NUMERIC binding to decimals.
- **Exit code**: `main`'s integer value is the process exit code (implemented-language-surface.md,
  Program shape).
- **Modules**: `include`/`import`, `pub`/`priv`, `sondc --emit-header`, feature gates.
- **Tests**: `test "..." {}` blocks run forked, with an 80 % basic-block coverage gate
  (`compiler/src/testing.rs`); 29 integration test files under `compiler/tests/` at the time of writing.

## 4. Gap analysis

Size: S = days, M = 1 to 3 weeks, L = a month or more. Priority: P1 = v1, P2 = soon after, P3 =
later. Verdict: **adopt** (as is), **modern** (adopt in a modern form), **reject**.

| # | Capability | What COBOL did | Sond today (verified) | What Sond should do | Verdict | Prio | Size |
|---|---|---|---|---|---|---|---|
| 1 | Exact fixed-point decimals of declared precision | `PIC S9(7)V99`: P digits, S after an implied point, decimal arithmetic | Literals compile to f64 (`codegen/expr.rs`); exact core in lib (`decimal.snd`, RFC-0022); P-digit fields in `decimal_field.snd` | `decimal<P,S>` type, i64 units for P <= 18, i128 later for P <= 38 | modern | P1 | M |
| 2 | ROUNDED and its modes | `ROUNDED`, `ROUNDED MODE` (2014): eight modes | `enum Rounding` in `decimal.snd`, all eight | Mandatory mode at every narrowing, no default | modern | P1 | done in lib |
| 3 | ON SIZE ERROR | A result that does not fit the receiving field runs the handler; without one the high digits are lost | `DEC_OVERFLOW` from `dec_field`, `dec_*_p` | A narrowing is fallible and the handler is mandatory; never silent truncation | modern | P1 | lib done / M (type) |
| 4 | Defined intermediate precision | Implementation-defined intermediates (IBM's ARITH(COMPAT/EXTEND)), a known source of disagreement | Core forms a*b/d from the exact 128-bit product, rounds once | Exact intermediates by typing: `+` widens P by 1, `*` adds P and S, `/` only through `div` with a result scale | modern | P1 | M |
| 5 | Storage formats: zoned (DISPLAY), packed (COMP-3), binary (COMP, COMP-4), native binary (COMP-5) | Usage clauses choose the byte encoding of a numeric field | Packed: `dec_to_packed`/`dec_from_packed` (`decimal_field.snd`); zoned and binary not yet | Encodings are annotations on record fields, not number types; arithmetic always on the exact value | modern | P1 packed+binary, P2 zoned | S each |
| 6 | Truncation of binary fields to the picture (COMP vs COMP-5, TRUNC option) | Binary fields cut to the picture's digits unless COMP-5 / TRUNC(BIN) | n/a | A binary field of P digits holds at most P digits, checked on encode | reject (the silent part) | - | - |
| 7 | Records with levels | 01..49 levels nest fields into records | Structs, one word per field; `u8[n]` views | `record` types with a byte-exact layout, nested records as fields | modern | P1 | M |
| 8 | REDEFINES | Two layouts over the same bytes | Raw views only | Variant records: one byte region, a discriminating field, only the current layout readable | modern | P2 | M |
| 9 | OCCURS, OCCURS DEPENDING ON | Fixed tables; variable tables with a count field | Fixed arrays `T[N]`, slices `T[]` | `Item[12]` and `Item[count] max 50` where `count` is an earlier field, bounds proven on decode | modern | P1 fixed, P2 depending on | S / M |
| 10 | Copybooks | `COPY` includes a shared layout textually | `include`/`import` of modules | A layout is a `pub record` in a module; no textual copy, no `REPLACING` | modern | P1 | done (modules exist) |
| 11 | MOVE CORRESPONDING | Copies fields with matching names between groups | none | Derived `copy_matching(dst, src)` listing its fields in `--explain`; narrowings among them still need a mode | modern | P3 | S |
| 12 | Level-88 condition names | Named values or ranges of a field | Enums; `where` refinements | `condition` sets on a field, exhaustive `match`, decode refuses unlisted values unless `other` is declared | modern | P1 | S |
| 13 | PICTURE editing and de-editing | `ZZZ,ZZ9.99CR`, `$`, `*` check protection, `B`, `0`, `/` | `bw_dec`, `dec_format` (plain text only) | `lib/any/edit.snd`: a picture compiled once, applied to a decimal; de-editing as its inverse | adopt | P1 | M |
| 14 | Report Writer | Declarative report: headings, control breaks, footings, sums, page overflow | none | `lib/any/report.snd`: control-break and page helpers; no special syntax | modern | P2 | M |
| 15 | Sequential files (fixed and variable records) | `ORGANIZATION SEQUENTIAL`, `RECORD VARYING` | `io.snd` (whole buffers) | `seqfile`: fixed and length-prefixed records, count and checksum trailer | modern | P1 | S |
| 16 | Relative files | Access by record number | none | `relfile`: fixed slots over `pread`/`pwrite` | adopt | P2 | S |
| 17 | Indexed files (ISAM, VSAM KSDS): primary and alternate keys, START, READ NEXT, REWRITE, DELETE | The core of every master-file system | In-memory hash map only (`map.snd`) | `keyfile`: on-disk B+tree, alternate keys, cursors, checksummed pages, WAL, fsync discipline | modern | P1 | L |
| 18 | Record locking | Locks on records under the file system or the monitor | none (`SYS_fcntl` number only) | Locks owned by an RFC-0022 transaction, released at commit or rollback | modern | P2 | M |
| 19 | FILE STATUS codes | Two characters after every I/O (`00`, `10`, `22`, `23`, `35`...) | `-errno` and module-specific codes (`tz.snd`) | `enum FileStatus` from every file operation, matched exhaustively; a table to COBOL codes for migrations | modern | P1 | S |
| 20 | SORT and MERGE with input and output procedures | `SORT ... USING/GIVING`, `INPUT/OUTPUT PROCEDURE`, external merge sort | Insertion sort private to `json.snd` | `sort.snd` (stable, keyed), `extsort` (external k-way merge), merge of sorted files; procedures are functions | modern | P1 | M |
| 21 | Code pages: EBCDIC, national (UTF-16) data | `USAGE DISPLAY` in the platform code page; `NATIONAL` as UTF-16 | UTF-8 only | UTF-8 inside; EBCDIC (CCSID 037, 500, 1140) and UTF-16 only as field encodings at the record edge | modern | P2 | S per table |
| 22 | INSPECT, STRING, UNSTRING | Tally, replace, concatenate, split by delimiters | `span.snd`, `words.snd`, `strings.snd` (old address API) | Slice functions: count, replace, join, split into fixed fields with overflow reported | modern | P2 | S |
| 23 | Date intrinsics and business days | `INTEGER-OF-DATE`, `DATE-OF-INTEGER`, `DAY-OF-INTEGER`, `TEST-DATE-YYYYMMDD`; day 1 = 1601-01-01 | `civil.snd` (days to date only), `time.snd`, `tz.snd`, `rfc3339.snd` | `date.snd`: `Date` as days since 1970-01-01 both ways, validation, add days and months with an explicit end-of-month rule, COBOL integer-date conversion; holiday calendars | adopt | P1 / P2 calendars | S / M |
| 24 | Batch discipline | `RETURN-CODE`, condition codes, checkpoint and restart | `main`'s value is the exit code; nothing else | `batch.snd`: exit-code table, atomic checkpoint, restart, injected inputs and clock (section 5.9) | modern | P1 | M |
| 25 | CALL by reference, content, value; fixed interfaces | `USING BY REFERENCE / CONTENT / VALUE`, `LINKAGE SECTION` | Value structs read-only, `*T` mutable, `extern fn`, `--emit-header` | Same shape; add a CI check of emitted headers | adopt | P1 | S |
| 26 | Dynamic CALL of load modules by name | Run-time binding by name | Static linking; RFC-0007 FFI | Not added: it defeats whole-program checks | reject | - | - |
| 27 | Transaction monitors (CICS units of work, SYNCPOINT, ROLLBACK) | Files and databases commit or roll back together | Postgres client sends BEGIN/COMMIT text | RFC-0022 transactions; keyed files join the same unit of work through their WAL | modern (in RFC-0022) | P2 | L |
| 28 | Decades of backward compatibility | 1970s programs still compile | No stability policy | Editions; a result never changes silently across editions | adopt | P1 (policy) | S |
| 29 | Standard test suite | NIST COBOL85 suite certifies compilers | `compiler/tests/*.rs`, `*_test.snd`, coverage gate | `tests/conformance/business/`, frozen per edition | adopt | P1 | M |
| 30 | Readability for auditors | English verbs, data division apart from logic | Contracts, effects, named invariants (draft) | `--explain` lists every narrowing, handler and file write; contracts on money paths | modern | P2 | M |
| 31 | GO TO, ALTER, PERFORM THRU | Unstructured control flow | Structured only | Not added | reject | - | - |
| 32 | Global WORKING-STORAGE | All data global to the program | Module globals, constant initialisers | No program-wide mutable record; state passes as parameters | reject | - | - |
| 33 | Verbose syntax (`ADD A TO B GIVING C`) | English verbs | Operators | Operators and functions | reject | - | - |
| 34 | Implicit truncation on MOVE | A shorter receiving field drops digits or characters | n/a | Every narrowing is written and checked | reject | - | - |

## 5. Design of the adopted items

### 5.1 `decimal<P,S>` [implemented: `compiler/tests/decimal_type.rs`, 12 tests, none ignored]

```sond
let price: decimal<9,2> = 19.99            // exact: 1999 units of 0.01
let qty: decimal<5,0> = 3
let line: decimal<15,2> = price * qty      // decimal<14,2>, widened into 15 digits: implicit
let total: decimal<9,2> = narrow(line, RoundHalfEven) else size_error { return 8 }
let vat = div(total, 21.00, scale: 2, round: RoundHalfUp) else size_error { return 8 }
let n: i64 = decimal_units(total)          // explicit bridge out; decimal_from_units(n) in
```

Typing rules, all at compile time:

- `1 <= P <= 18` and `0 <= S <= P`, so units fit an i64. This is the final range; `P <= 38` is not planned and a larger P is E2301.
  E2305 otherwise.
- A literal takes its type from the context. More decimals than S, or more digits than P, is
  E2304 quoting the literal. Literals are never rounded.
- `a + b`, `a - b`: same S required (E2301 names `rescale`); the result is
  `decimal<max(Pa,Pb)+1, S>`. Within 18 digits this cannot overflow, so `+` needs no run-time check.
- `a * b`: `decimal<Pa+Pb, Sa+Sb>`; past 18 digits the product is narrowed in the same expression
  with `mul(a, b, scale: S, round: M)` (lowers to `dec_mul_p`).
- `/` on decimals does not exist: E2303 names `div` and a rounding mode. `div(a, b, scale: S,
  round: M)` lowers to `dec_div_p`.
- Fewer digits or a smaller scale in the destination is a narrowing, written `narrow(x, M)`
  (E2302 otherwise). A narrowing is fallible: it carries `else size_error { ... }` or flows into
  a `DecResult`. This is COBOL's `ON SIZE ERROR`, except that leaving it out does not compile.
- `narrow`, `rescale`, `div` and `mul` without `else size_error { .. }` is E2307.
- No implicit flow to or from `i64` or `f64` (E2306 names `decimal_units`).
- Widening (more digits, same or larger scale) is implicit and exact.
- Comparison needs the same scale; otherwise `rescale` first.

Lowering: the value is the i64 count of units; `+`, `-` and comparisons are machine instructions;
`narrow`, `mul`, `div` and `rescale` call `decimal_field.snd`, which calls the RFC-0022 core.
`money<C>` lowers to the same calls with `S = exponent(C)`.

### 5.2 Records with byte-exact layouts [design]

```sond
pub record Customer layout big_endian {
    id: u32                                  // binary; 9 digits fit
    name: text<30> ebcdic037                 // fixed 30 bytes, space padded, converted at the edge
    balance: decimal<11,2> packed            // COMP-3: 6 bytes
    status: u8 condition { Active = 'A', Closed = 'C', Suspended = 'S' }
    monthly: decimal<9,2> zoned [12]         // OCCURS 12, DISPLAY, trailing sign
    count: u16
    lines: Line[count] max 50                // OCCURS 0 TO 50 DEPENDING ON count
}
```

- A `record` is a value with typed fields plus a byte layout: field order is byte order, no hidden
  padding, every field's encoding explicit or the record's declared default.
- The compiler generates `encode(r, out: u8[]) -> FileStatus`, `decode(b: u8[])` returning the
  record or a decode error naming the field, and the byte size (fixed, or a maximum for
  `[count]`). A bad packed nibble, a zoned digit outside the code page or an unlisted `condition`
  value is a decode error, never a garbage number.
- Round-trip law, generated as a property test for every record type: `decode(encode(r)) == r`,
  and `encode(decode(b)) == b` for every `b` that decodes (modulo declared padding).
- REDEFINES becomes a variant record: one byte region, several layouts, a discriminating field;
  reading a layout that is not the current one does not compile.

### 5.3 Copybooks [design]

A copybook is a module: `pub record Customer` in `layouts/customer.snd`, imported where needed.
`--emit-header` emits the layout with its hash (SHA-256 of the canonical layout description); an
importer pins the hash, so a changed published layout is a compile error until the importer
accepts it.

### 5.4 `condition` sets (level 88) [design]

`condition { Active = 'A', Closed = 'C', Overdue = 30..999 }` names values or ranges of a field.
`match` over them is exhaustive; decode refuses an unlisted value unless the set declares `other`.
It is an `enum` whose representation is the field's own bytes, so no translation table can drift.

### 5.5 Edited output and de-editing [design]

`lib/any/edit.snd`: `edit_compile("ZZZ,ZZ9.99CR")` checks a COBOL picture once (at compile time for
a literal picture) and returns a plan; `edit(plan, units, scale, out)` writes it. Zero suppression
`Z`, check protection `*`, floating `$` `+` `-`, `CR`/`DB`, insertion `,` `.` `B` `0` `/`, and the
decimal-point character as a plan option (COBOL's `DECIMAL-POINT IS COMMA`), never from the
environment. `deedit(plan, text)` gives the decimal back or a parse error. More digits than the
picture holds is a size error, not a cut.

### 5.6 Keyed files [design]

`lib/x86_64/linux/keyfile.snd`, a B+tree on disk:

- Fixed 4 KiB pages, each with a CRC-32C and its own page number; a superblock replaced by
  temp-file, fsync, rename and directory fsync, as RFC-0018's `meta`.
- Every change goes through a write-ahead log of page images with checksums and a commit record;
  recovery replays committed records and cuts a torn or corrupt tail (RFC-0018's recovery rule).
  `fsync` before a commit is acknowledged; group commit later.
- API: `kf_open`, `kf_write(key, rec)`, `kf_read(key)`, `kf_start(key, Ge | Gt | Eq)`, `kf_next`,
  `kf_prev`, `kf_rewrite`, `kf_delete`; alternate keys declared at creation, unique or with
  duplicates. Every call returns `FileStatus`.
- Record locks belong to an RFC-0022 transaction: `kf_read_for_update` inside a transaction locks
  the key until commit or rollback, and the keyed file's WAL takes part in that transaction.
- Tests: SIGKILL a writer at random points and check that recovery gives exactly the committed
  set; a model test against `map.snd` plus ordered iteration; a flipped byte gives a checksum error
  naming the page.

### 5.7 Sequential and relative files [design]

`seqfile`: fixed or length-prefixed records and a trailer with the record count and a checksum, so
a truncated file is detected. `relfile`: fixed slots by number over `pread`/`pwrite`. Both return
`FileStatus`.

### 5.8 Sort and merge [design]

`lib/any/sort.snd`: a stable merge sort over a slice with a compare function; no randomised pivots,
so the order is the same on every run. `extsort`: runs sorted in memory, spilled to temporary
files, merged k-way; the input procedure is a function that yields records and the output procedure
one that receives them. Equal keys keep input order (COBOL's `WITH DUPLICATES IN ORDER`, always).

### 5.9 Batch runner conventions [design]

- Exit codes 0 ok, 4 warning, 8 error, 12 severe, 16 terminal (the COBOL and JCL convention) as
  named constants in `lib/any/batch.snd`.
- Checkpoint: every N records the job writes its position and accumulators atomically; `--restart`
  resumes from it. The test kills the job mid-run and checks that the restarted output equals the
  uninterrupted output byte for byte.
- Determinism: the clock, the run date and any randomness enter as parameters of the job
  (`run_date: Date`), never from a hidden call, so a rerun with the same inputs is identical. This
  is the rule RFC-0018 imposes on replicated programs (inputs through interceptors), so a batch job
  runs replicated without change.
- Idempotence: outputs are written under a temporary name and renamed at the end; a rerun replaces,
  never appends.

### 5.10 Calls and interfaces

Value parameters (by content), `*T` (by reference), scalars (by value), `extern fn` and
`--emit-header` exist. Added [design]: a CI check that compares a library's emitted header with the
committed one, so a changed interface is a reviewed change.

### 5.11 Stability and conformance [design]

- Editions: a module declares `edition 2027`; an edition never changes the result of a program that
  compiled under it. A deprecation is a warning in one edition and an error in a later one, never a
  silent change of result.
- `tests/conformance/business/`: one program per adopted row of section 4 with its expected output,
  frozen per edition, run on every target.

### 5.12 Auditability [design]

`sondc --explain=decimal` lists every narrowing with its rounding mode and size-error handler;
`--explain=io` every file write and commit. Money paths carry `ensures` contracts on totals.

## 6. Rejected, and why

GO TO, ALTER and PERFORM THRU (unstructured control); global WORKING-STORAGE (state reachable from
everywhere is what makes an old program impossible to change); verbose syntax (operators are what
every reader already knows); silent truncation on MOVE and on binary fields (an expensive and
invisible bug class); dynamic CALL by name (defeats whole-program checking); textual COPY with
REPLACING (modules give the same reuse with names that resolve); implementation-defined
intermediate precision (replaced by exact typing).

## 7. Phased plan

| Phase | Content | Test criteria | Estimate |
|---|---|---|---|
| 1 | Gap analysis; `decimal_field.snd` on the RFC-0022 core (P-digit size errors, operand and result scales, packed decimal); red tests for `decimal<P,S>` | `lib/any/decimal_field_test.snd` green in CI; `compiler/tests/decimal_type.rs` red for the right reason | 1 week |
| 2 | `decimal<P,S>` in the compiler: type syntax, literals, `+`, `-`, comparisons, `narrow`, `mul`, `div`, `rescale`, E2301..E2306, `decimal_units`/`decimal_from_units`; f64 literals keep working in an `f64` context | `decimal_type.rs` green; the stdlib suite unchanged | 2 to 3 weeks |
| 3 | `record` layouts: binary, packed, zoned and text fields, fixed OCCURS, `condition`; generated encode/decode and round-trip property tests | A round-trip property per record; decode errors name the field | 3 weeks |
| 4 | `date.snd`, `edit.snd`, `sort.snd`, `seqfile`, `FileStatus`, `batch.snd` | Restart equals uninterrupted; picture tables | 3 weeks |
| 5 | `keyfile` B+tree with WAL and alternate keys; external sort | SIGKILL crash tests; model test against `map.snd` | 4 to 6 weeks |
| 6 | Record locks in RFC-0022 transactions; EBCDIC and UTF-16 field encodings; OCCURS DEPENDING ON; variant records; report helpers; editions and the conformance suite | Conformance suite green on every target | 6 weeks |

Must exist in v1: rows 1 to 5, 7, 9 (fixed), 10, 12, 13, 15, 17, 19, 20, 23 (without calendars),
24, 25, 28, 29. Later: 8, 9 (depending on), 11, 14, 16, 18, 21, 22, 23 (calendars), 27 (with
RFC-0022), 30.

## 8. Phase 1 status

Measured in CI (`ci/business-tests.sh`, debian:trixie):

- `lib/any/decimal_field_test.snd` against `lib/any/decimal_field.snd`: **[implemented]**
  `13 test(s), 0 failed | coverage 98/108 (90%)`. Red before the module
  existed: `cannot read lib/any/decimal_field.snd`.
- `lib/any/decimal_test.snd` (RFC-0022's core, same run): `29 test(s), 0 failed`.
- `compiler/tests/decimal_type.rs`: **[red]** first, `0 passed; 8 failed`, every case for
  the intended reason: `decimal<P,S>` did not parse yet (`unexpected token in expression: <`).
  **[implemented]** since phase 2: `compiler/src/fixed.rs` gives
  E2301..E2307, and the file holds 12 tests, none `#[ignore]` (the 8 above plus `narrow`,
  `rescale`/`div`, E2307 and `RoundExact`).
- Compiler limits met on the way, each worked around in the library and left to the compiler
  work: a contract (`ensures`) on a function with an early `return` is refused; the bounds prover
  does not accept `out[0]` on a heap slice of known size, so byte access goes through guarded
  helpers; a struct returned by a call and passed straight into a by-value parameter reads the
  wrong memory, so results are bound to locals; a struct reassigned inside a branch and a stored
  `&&` chain miscompiled for RFC-0022's `dec_rescale`, so `decimal_field.snd` builds each result
  once from scalars.
- An earlier stand-alone decimal core was dropped so the language keeps one core.

## 9. Open questions

1. An unsuffixed decimal literal with no typed context: exact decimal (breaks today's f64 users) or
   f64? Recommendation: exact decimal in the first edition; `f64` only in an `f64` context.
2. P up to 18 (i64) in v1 and 38 (i128) later, or 38 from the start? Decided: 18, final.
3. Keyed files: our own B+tree or a bound SQLite? Recommendation: our own, with RFC-0018's log
   discipline, so it joins RFC-0022 transactions and runs under replicated mode.
4. EBCDIC now or on demand? Recommendation: on demand, as field encodings only.
5. The 0/4/8/12/16 exit-code convention as the standard for every Sond batch job? Recommendation:
   yes.

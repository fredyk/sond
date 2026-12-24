# RFC-0022: Money as a type, and transactions as control flow

| Field       | Value |
|-------------|-------|
| RFC         | 0022 |
| Status      | **Part A phase 1 IMPLEMENTED** (`money<C>`, literals, same-currency `+ - *int` and comparisons, refusals E2201-E2210, `lib/any/decimal.snd`, `lib/any/money.snd`). **Part B phases B1-B5 IMPLEMENTED** (parser and AST for §5, the rewrite of §6 in `compiler/src/transaction.rs`, refusals E2220-E2231, `ensures` at commit, `for update` as a call to the driver, `lib/any/db/tx.snd` with the `Tx` interface of §7.6 and its method `tx_rows_ordered`, the effect search of §7.1 in `compiler/src/transaction_effects.rs`, the PostgreSQL driver `lib/any/db/postgres/tx_driver.snd` with the examples of §8 run against a real server by `ci/tx-pg-tests.sh`; replicated mode, §7.7: `compiler/src/replicated_tx_runtime.snd`, the `TxLog` port of `lib/any/db/tx_log.snd`, the failover test, and its PostgreSQL provider `lib/any/db/postgres/tx_log.snd`). |
| Date        | 2026-12-12 |
| Authors     | Jhon Magdalena Vila |
| Motivation  | Business code is about amounts of money and about changes to a database that must happen entirely or not at all. In the languages in use today both depend on discipline: money held in a float or a bare integer, and transactions opened and closed by hand. In Sond both become rules the compiler checks. |
| Related     | RFC-0010 (lock ranks, spawn/par), RFC-0011 (effects, `ProcExit`), RFC-0012 (checked arithmetic, the prover), RFC-0013 (arena lifetimes), RFC-0015 (named invariants), RFC-0018 (replicated mode), RFC-0019 (`on change`), RFC-0020 (self-hosting), RFC-0023 (business decimals, which build on the same decimal core) |

Two parts:

- **Part A** makes an amount of money a type of its own, `money<EUR>`. The currency is part of
  the type, and the value is an exact integer of minor units.
- **Part B** makes a database transaction a block whose exits are the only ways out: commit when
  the block ends normally, rollback on any other exit. Savepoints, row locks, retries and effects
  that cannot be undone get rules the compiler checks.

---

## Part A: money

## 1. Rules that no exception may break

1. **An amount is never a float.** It is an integer count of the currency's minor units held in an
   i64, so 12.34 EUR is 1234. Intermediate products such as `a * b / d` go through an exact
   128-bit path.
2. **The currency is in the type.** `money<EUR>` and `money<USD>` are different types, so mixing
   them is a compile error and never a run-time check.
3. **An amount and a number never convert implicitly.** The only ways across are two explicit
   bridges that are easy to grep for: `money_minor(m)` (amount to integer) and `money_from_minor(n)`
   (integer to amount, with the currency taken from where the value goes).
4. **Every division states how it rounds.** The `/` operator does not work on an amount. Dividing
   is done with `money_allocate` (shares that add up exactly) or with a function that takes one of
   the 8 rounding modes.
5. **Overflow is never silent.** The language operators trap (§3.4). The library functions return
   an error value.
6. **The core does not depend on the locale.** Formatting and parsing always use `.` as the
   decimal mark and no grouping. Local formats such as `1.234,56 €` belong to a presentation layer
   on top.

## 2. Grammar additions (implemented)

```
type      ::= ... | "money" "<" CURRENCY ">"
atom      ::= ... | NUMBER CURRENCY            -- an amount literal: 12.34 EUR, 500 JPY, 12 EUR
CURRENCY  ::= an identifier in the ISO 4217 table of §2.1
```

- **No new keyword.** `money<` is recognised only in type position. A number followed by an
  identifier is an amount literal only if that identifier is in the currency table. Any other
  identifier keeps its old meaning, so `let EUR = 40` still compiles (this is tested).
- **Fraction digits must match exactly.** A literal carries exactly as many fraction digits as the
  currency has minor digits: `12.34 EUR`, `500 JPY`, `1.234 KWD`, `1.2345 CLF`. A whole number
  means whole units, so `12 EUR` is 12.00 EUR. `12.3 EUR`, `12.345 EUR` and `5.0 JPY` are refused
  with E2207. *Rejected alternative:* padding `12.3` to `12.30`. A literal written with the wrong
  number of digits is usually the wrong currency or a typo, and the price of a strict rule is one
  extra character.
- **A negative amount** is unary minus applied to the literal, `-3.50 EUR`. As a consequence the
  most negative i64 cannot be written as a literal: `-92233720368547758.08 EUR` overflows before
  the negation is applied. This is accepted, because the bound is about 92 million billion euros.
- **`as money<C>` is refused at parse time** (E2206). Only the parser builds a cast to money, and
  only from a literal.

### 2.1 The currency table

`compiler/src/money.rs::exponent` holds the table. It covers:

- **0 minor digits:** BIF CLP DJF GNF ISK JPY KMF KRW PYG RWF UGX UYI VND VUV XAF XOF XPF.
- **3 minor digits:** BHD IQD JOD KWD LYD OMR TND.
- **4 minor digits:** CLF UYW.
- **2 minor digits:** the common currencies (EUR, USD, GBP, CHF, ...).

A code missing from the table is refused with E2208. A wrong exponent multiplies every amount by a
power of ten, so the compiler refuses an unknown code rather than guess. The table only grows; an
exponent never changes. If ISO ever redenominates a currency, the new money gets a new code, as
it always has.

## 3. Typing rules (implemented in `ptrcheck.rs`, kind `KT::Money(code)`)

| Expression | Result | Otherwise |
|---|---|---|
| `a + b`, `a - b` with `a, b: money<C>` | `money<C>` | different currencies: **E2201** |
| `a == b`, `!=`, `<`, `<=`, `>`, `>=` | `bool` | different currencies: **E2201** |
| `a + n`, `a == n` with `n` an integer or a decimal | | **E2202** (write `0.00 EUR`) |
| `a * k`, `k * a` with `k` an integer | `money<C>` | `k` a decimal: **E2202**; `a * b`: **E2204** |
| `-a` | `money<C>` | |
| `a / x`, `a % x` | | **E2203**: use `money_allocate` or a rounding mode |
| `& | ^ << >> >>> ~`, `not`, `&& ||` on an amount | | **E2204** |
| `let n: i64 = a`, an argument, a return, a field, an assignment | | **E2205** (`money_minor`) |
| `let m: money<C> = 100` | | **E2205** (`money_from_minor` or `1.00 EUR`) |
| `a as i64` | | **E2205** |
| `5 as money<C>` | | **E2206** (parse time) |
| `12.3 EUR` | | **E2207** |
| `money<XYZ>` | | **E2208** |
| a literal past i64 minor units | | **E2209** |
| `money_from_minor(n)` with no `money<C>` destination | | **E2210** |

These rules apply at every place where a value moves from one binding to another: `let`, an
assignment, a call argument, a return value, a struct field and a global initializer. The money
rules reuse the descriptor and pointer machinery that is already there, for two reasons:

- an amount is one more "this value is a number underneath and must not be used as one";
- the pass already fails open when it cannot infer a type (`Unknown`), and that is the right
  default for a first slice.

The open-failure cases that remain are listed in §10.

**Why compile errors rather than a run-time currency field.** A currency stored with each value
would be checked once per operation and fail in production. A currency in the type is checked
once, before the program runs. Code that handles several currencies at once (an FX desk) holds an
enum of typed amounts, or works at the minor-unit level with the currency next to it, through the
bridges. That code is rare and easy to spot by design.

### 3.1 Error codes

| Code | Meaning |
|---|---|
| E2201 | two currencies meet |
| E2202 | an amount meets a plain number |
| E2203 | division or remainder without a rounding mode |
| E2204 | an operation that has no meaning for an amount |
| E2205 | implicit conversion between an amount and a number |
| E2206 | `as money<C>` |
| E2207 | the literal's digits do not match the currency |
| E2208 | unknown currency |
| E2209 | the literal does not fit |
| E2210 | `money_from_minor` with no `money<C>` destination |
| E2211-E2219 | reserved for part A phase 1b and 2 (§9) |
| E2220-E2239 | part B (§7.8) |

Every code is appended to its message in brackets, so a test, a tool or the RFC-0020 self-hosted
compiler can match the code and not the wording.

### 3.2 Desugaring (implemented in `money.rs::lower_money`)

`lower_money` runs after the first block of checks has passed:

- a literal `Cast(Int(minor), money<C>)` becomes `Int(minor)`;
- `money_minor(x)` becomes `x`;
- `money_from_minor(x)` becomes `x`.

Declared types stay `money<C>`. The backend lays out any unknown named type as one i64 word, and
keeping the type means a generated header still shows the currency of a public function. No AST
node was added. That keeps the 31 exhaustive matches over `Expr` and `Stmt` untouched, and it
leaves less to port in RFC-0020.

### 3.3 The shared decimal core (`lib/any/decimal.snd`)

Money is a decimal number whose scale is fixed by its currency. The core is written once, for
`money<C>` and for RFC-0023's `decimal<P,S>`:

- **Representation:** a value is an i64 and a scale from 0 to 18.
- **Rounding:** 8 modes, `RoundHalfEven`, `RoundHalfUp`, `RoundHalfDown`, `RoundDown`, `RoundUp`,
  `RoundFloor`, `RoundCeiling` and `RoundExact`. These are COBOL 2014's ROUNDED MODE options and
  `java.math.RoundingMode`, so code ported from either keeps its meaning. The names carry a
  `Round` prefix because Sond variant names are global.
- **Arithmetic:** `dec_add`, `dec_sub`, `dec_neg` and `dec_mul`, all checked and returning an
  error on overflow.
- **`dec_muldiv_round(a, b, d, mode)`:** computes `a * b / d` from the exact 128-bit product and
  rounds it once. Every ratio, tax, conversion and rescale is built on this one function, so
  there is a single rounding and it happens at a single place.
- **`dec_rescale`, `dec_format`, `dec_parse`:** locale-independent. Parsing is strict: no
  exponent, no grouping, `.` only, and extra fraction digits are refused unless they are zeros.
- **Errors:** every function returns `DecResult { value, err }`. The error codes are `DEC_OK`,
  `OVERFLOW`, `DIV_ZERO`, `INEXACT`, `BAD_SCALE` and `BAD_INPUT`.

**`decimal<P,S>` (handed to RFC-0023).** `decimal<P,S>` with `P <= 18` is an i64 at scale `S`, and
`money<C>` is `decimal<18, exponent(C)>` plus a currency tag. `P <= 38` needs two words and a
`dec128_*` set with the same API. RFC-0023 owns that extension and the PIC/COMP-3 layouts.
`decimal.snd` names nothing from RFC-0023.

### 3.4 Overflow: trap, not an error value

**Decision.** `+`, `-` and `*` on `money<C>` trap on overflow. The library functions
(`dec_*`, `money_*`) return an error value.

Reasons:

- An error value on every `+` makes each line of business arithmetic a `match`. The noise hides
  the logic, and people learn to unwrap it without looking.
- An amount that does not fit in an i64 (about 9.2 * 10^16 euros) almost always means a bug, not
  data. The useful response is to stop.
- A trap kills the process before `COMMIT`, so the database rolls the transaction back (§7.4).
  This gives atomicity for free; an error value could be ignored and then committed.
- RFC-0012's prover is already turning provable overflow into a compile error. A trap is the
  run-time half of the same rule.

**Status.** Built (phase A1b). After the checks pass, `money::lower_money` turns `+`, `-`, `*`
and unary `-` on an amount into the intrinsics `__money_add`, `__money_sub`, `__money_mul` and
`__money_neg`. On x86-64 each is the plain instruction followed by `jno` over a `ud2` (SIGILL); on
aarch64 `adds`/`subs`/`negs` with `b.vc`, and `mul` with `smulh` compared against the sign of the
low half, over a `brk`. A `wrapping fn` does not change this: the amount still traps. Contracts and
refinements are left as plain arithmetic, because they are propositions for the prover. Code that
needs to handle overflow itself calls the `dec_*` functions.

*Rejected:* saturation, which turns a bug into a wrong figure that looks plausible. *Rejected:*
an error value on the operators, for the reasons above.

### 3.5 Library (`lib/any/money.snd`, implemented)

| Function | What it does |
|---|---|
| `money_allocate(total, ratios, out)` | Largest remainder (Hamilton). Each share gets its exact part rounded toward zero, and the leftover units go to the largest remainders, lowest index first on a tie. **Sum invariant:** the shares add up to `total` exactly, and each share is its floor or its floor + 1. A negative total is split as the mirror of the positive one. |
| `money_mul_ratio(a, num, den, mode)` | `a * num / den`, rounded once. |
| `money_tax(net, num, den, mode)` | The tax on a net amount; the rate is rational (21/100). |
| `money_gross_from_net` | net + the rounded tax, so gross - net is exactly the tax shown on the document. |
| `money_net_from_gross` | `gross * den / (den + num)`; the tax is then gross - net, so net + tax == gross always. |
| `money_convert(a, from_exp, to_exp, rate_units, rate_scale, mode)` | The rate is a decimal as a bank quotes it (1.0832 is 10832 at scale 4). There is one rounding, on the result. |

At the language level these take minor units, `money_minor(m)`, and their results go back with
`money_from_minor(...)` into a typed binding. Phase 2 (§9) wraps them in typed signatures once
the language has generics over the currency.

*Rejected:* a float exchange rate. *Rejected:* rounding the rate before applying it, which
rounds twice. *Rejected:* allocation by repeated division (the remainder goes to the last share),
because it gives a biased result that depends on the order of the shares.

### 3.6 JSON and SQL

- **JSON:** an amount is the string `"12.34"` plus a separate currency field, never a JSON number.
  Many JSON readers parse numbers into doubles. When parsing, fewer digits are padded (`"12.3"` is
  1230) and extra digits are accepted only if they are zeros. This is `dec_parse`.
- **SQL:** `NUMERIC(p, s)` is converted exactly, through its text form or its binary base-10000
  form, never through `float8`. A column whose scale differs from the currency's exponent is
  refused when the query is prepared, not rounded.

### 3.7 Determinism

Every operation on an amount is integer arithmetic plus a rounding mode named in the source, with
no float, no locale and no clock. The same inputs give the same bits on every replica. This is
what RFC-0018 (replicated mode) and RFC-0019 (`on change`, which runs on every replica) require,
and no special case is needed.

### 3.8 Worked example A: an invoice with tax spread over its lines

```sond
include "any/money.snd"

struct Line { net: money<EUR>, qty: i64 }

// The invoice's tax is computed ONCE on the total (as the tax authority does), then spread
// back over the lines in proportion to their net, so the lines' taxes add up to it exactly.
fn invoice_tax(lines: Line[], line_tax: i64[]) -> money<EUR> {
    let mut total = 0.00 EUR
    let weights: i64[64]
    let mut i = 0
    for i < lines.len {
        let l = lines[i]
        total = total + l.net * l.qty
        weights[i] = money_minor(l.net * l.qty)
        i = i + 1
    }
    let t = money_tax(money_minor(total), 21, 100, RoundHalfEven)
    if t.err != DEC_OK { return 0.00 EUR }
    let err = money_allocate(t.value, weights[0:lines.len], line_tax)
    money_from_minor(t.value)
}
```

`total / 3` would be refused with E2203. `money_allocate` is the rounding rule written in the
source.

---

## Part B: transactions

## 4. Rules that no exception may break

1. **A transaction is a block.** It commits when it ends normally and rolls back on every other
   exit. No path can leave one open.
2. **Inside it, only effects that can be undone.** An email, an HTTP request, a channel send or a
   process that outlives the block is refused unless it is moved to `after commit` or explicitly
   marked as reversible or idempotent.
3. **A row lock is a value with a lifetime.** It cannot outlive its transaction, and the compiler
   checks it the way it checks memory from an arena.
4. **A retry is bounded and deterministic.** It covers serialization failures and deadlocks only,
   with a literal bound and a fixed backoff table.
5. **No concurrency crosses the transaction boundary.** No spawn, par or fork inside the body.

## 5. Grammar (implemented)

```
tx_expr    ::= "transaction" IDENT "in" expr tx_clause* block
tx_clause  ::= "isolation" ("read_committed" | "repeatable_read" | "serializable")
             | "retry" INT
             | "ensures" "{" expr "}"
stmt       ::= ... | "savepoint" IDENT block
             | "rollback" "to" IDENT
             | "rollback" [expr]
             | "after" "commit" block
lock_expr  ::= "for" "update" call ["nowait" | "skip" "locked"]
```

- **Contextual keywords.** `transaction`, `savepoint`, `rollback`, `commit`, `after`, `nowait`,
  `skip` and `locked` are keywords only where the grammar puts them, the way `arena` already is.
  Programs that use these words as names keep compiling; there are two green tests for this.
  `for update` cannot be confused with a loop, because a loop condition never starts with the
  identifier `update` followed by a call.
- **The result.** A transaction is an expression whose value has the type
  `enum TxOutcome { Committed, RolledBack(i64), Exhausted, Failed(i64) }`, and it must be
  consumed. A transaction whose outcome is ignored is refused (E2220), the same rule as for a
  `proc`.

## 6. Semantics and desugaring

`let o = transaction tx in db isolation serializable retry 3 { BODY }` lowers to:

```
let mut __attempt = 0
let mut o = Failed(0)
for {
    let tx = db.begin(serializable)        -- Tx driver, §7.6
    <BODY, with each `rollback c` becoming: tx.rollback(); o = RolledBack(c); break>
    let r = tx.commit()
    if r == OK { o = Committed; <run this attempt's after-commit queue>; break }
    if is_retryable(r) && __attempt < 3 { __attempt = __attempt + 1; backoff(__attempt); continue }
    o = if is_retryable(r) { Exhausted } else { Failed(r) }
    break
}
```

- **Exits.** The block has 2 legal exits:
  - falling off the end, which commits;
  - `rollback [code]`, which rolls back and yields `RolledBack(code)`.

  `return`, `break` and `continue` aimed at something outside the block are refused (E2221).
  *Rejected:* an implicit rollback on `return`. It makes "commit" depend on which syntax happened
  to end the block, and a stray `return` in a refactor would silently discard writes.
- **A trap or a crash** inside the body ends the process. The connection drops, and the server
  rolls back. This is the database's own guarantee, not something the compiler has to provide.
- **Savepoints.** `savepoint name { ... }` lowers to `tx.savepoint("name")` at the start and
  `tx.release("name")` at the end. `rollback to name` is legal only lexically inside that
  savepoint (E2222). It rolls back to the savepoint and continues after its block.
- **Nested transactions.** A transaction opened on a `Tx`, rather than on a connection, is an
  anonymous savepoint. Its `rollback` affects only that savepoint. Its `retry` clause is refused
  (E2223), because a serialization failure always ends the whole transaction.
- **`after commit { ... }`.** Each attempt queues these blocks. The queue runs once, in source
  order, after a successful commit. It is discarded on rollback and on a failed attempt. This is
  the only place where outer variables may be assigned and irreversible effects are allowed.
- **No writes outward.** The body may not assign outer variables or globals (E2224), so a retried
  attempt starts from the same state, and an RFC-0019 `on change` never fires in the middle of a
  transaction. Values come out through the outcome or through `after commit`.

## 7. The checks

### 7.1 Effects that cannot be undone (E2225)

The check reuses RFC-0011's call-graph effect inference, the same shape as the `ProcExit` effect
of RFC-0010 §7c (`check_no_process_exit_in_spawn`). A function has the effect `Irreversible` if it
reaches any of: a raw `syscall`, `write` to a descriptor that is not the transaction's own
connection, `print*`, the network modules, `spawn`, `par`, `fork` or a channel send. A call with
that effect inside a transaction body is refused, and the message names the path that leads to it.

Two attributes, both explicit and greppable, allow exceptions:

- `#[effect(reversible)]` on the audited functions of the database driver, which write through the
  transaction;
- `#[idempotent]` on a call that is safe to repeat, such as an upsert keyed by a request id.

### 7.2 No concurrency across the boundary (E2226)

`spawn`, `par` and `fork` are refused inside a transaction body, for 2 reasons:

- a thread started inside the body could outlive it and keep acting after the outcome is decided;
- the connection is not shared between threads.

This is the same rule as RFC-0010's "a thread sees only the capabilities it is given", with the
`Tx` as a capability that cannot be shared. `races.rs` does not need to change: a `Tx` never
reaches a spawned body, so no race involving it exists.

### 7.3 Row locks: `for update` (E2227-E2229)

`let a = for update tx_row(tx, ACCOUNTS, id) [nowait | skip locked]` returns a `Locked<T>`.

- **Lifetime.** The lock belongs to the innermost transaction. Its escape is checked like memory
  from an arena (`check_arena_escapes`, RFC-0013): it may not be stored in an outer variable,
  returned or captured by `after commit` (E2227).
- **Query text.** The driver appends the locking clause itself. A query literal that already
  contains `for update` is refused (E2228), so there is only one way to write a lock.
- **Lock ordering, where it can be decided** (E2229):
  - two locks on the same query in one transaction need keys that are proven to be in ascending
    order (the prover of RFC-0012), or must go through `tx_rows_ordered`, which sorts the keys;
  - across tables, a query constant may carry `#[lock_rank(N)]`, and the locks must be taken in
    increasing rank. This is RFC-0010 §5's rank discipline applied to rows.

  When neither can be decided, the program compiles and the deadlock is left to the retry (§7.5).

### 7.4 `ensures` at commit (E2230)

`ensures { balanced(tx) }` is checked right before `COMMIT`. If it is false, the transaction rolls
back with `Failed(E2230)`. Where RFC-0015's named invariants can prove the condition statically,
the run-time check is dropped. This is the `assert balanced` idea: an invariant such as
"the sum of a transfer's legs is zero" is stated once, on the transaction.

### 7.5 Retry

`retry N` re-runs the body only on SQLSTATE `40001` (serialization failure) and `40P01`
(deadlock). The rules:

- `N` must be a literal (E2231);
- there are at most `N` extra attempts;
- the backoff comes from a fixed table (1, 2, 4, 8, ... ms, capped at 100 ms), with no randomness,
  so replicas and tests behave identically;
- any other error yields `Failed(code)` with no retry.

*Rejected:* jitter from a random source. It is the usual advice for a herd of clients, but here it
would break determinism (RFC-0018). A deployment that needs jitter can derive it from the
transaction id.

### 7.6 The `Tx` driver interface (RFC-0014 port)

As built, in `lib/any/db/tx.snd`, declared with `port`, the word for an RFC-0014 interface. The
functions carry the prefix `tx_` because a provider's functions are spliced into the program as
plain functions, where `commit` or `exec` would collide with the program's own names. The
connection and the transaction are both `i64` handles; `tx_sleep_ms` is the wait between two
attempts of §7.5, a driver function so that a test driver does not sleep.

```
pub port Tx {
    fn tx_begin(conn: i64, isolation: i64) -> i64      // a handle >= 0, or 0 - error code
    fn tx_commit(tx: i64) -> i64                       // 0, or the error code
    fn tx_rollback(tx: i64) -> i64
    fn tx_savepoint(tx: i64, name: string) -> i64
    fn tx_release(tx: i64, name: string) -> i64
    fn tx_rollback_to(tx: i64, name: string) -> i64
    fn tx_lock_row(tx: i64, sql: string, key: i64, mode: i64) -> i64
    fn tx_exec(tx: i64, sql: string, args: i64[]) -> i64
    fn tx_query(tx: i64, sql: string, args: i64[], out: i64[]) -> i64
    fn tx_sleep_ms(ms: i64) -> i64
}
```

Isolation is passed as 0 (no clause: the server's default), 1 `read_committed`, 2
`repeatable_read`, 3 `serializable`; the lock mode as 0 (wait), 1 `nowait`, 2 `skip locked`. An
error code is the driver's: a SQLSTATE is packed into an `i64` with its 5 characters as the bytes
of the number, so `40001` is `TX_SERIALIZATION_FAILURE` and `40P01` is `TX_DEADLOCK`, the two
codes `tx_retryable` accepts. The program selects its driver with `use Tx`, as for any RFC-0014
interface.

PostgreSQL is the first implementation, over the wire protocol, with `NUMERIC` converted as in
§3.6. A driver for another database must state which isolation levels it supports; a transaction
that asks for one the driver lacks is refused at the connection, never quietly downgraded.

### 7.7 Replicated mode (RFC-0018)  **[implemented]**

- **One log entry per transaction.** The leader runs the transaction. Its outcome, together with
  the values the body read, becomes a single Raft log entry. Followers replay the entry with
  database access suppressed, so they compute the same state without touching the database again.
- **Failover.** A deterministic transaction id (term + log index) is written into a
  `sond_tx_log` table inside the same database transaction. A new leader that finds an entry
  without a recorded outcome looks that id up in the table and learns whether the commit happened.
- **What this changes in RFC-0018 §8.** Database effects become exactly-once. Effects in
  `after commit` stay at-least-once, as RFC-0018 §8 says for every external effect.

As built (`compiler/src/replicated_tx_runtime.snd`, appended to a `--replicas` build that has
`use Tx`):

- **The unit is an attempt.** From `tx_begin` to the `tx_commit` or `tx_rollback` that ends it,
  so a retried transaction is one attempt per try. Its log entries are `TXBEGIN`, appended and
  committed by a quorum before the leader opens the database transaction, and `TXEND`, which holds
  every driver result of the attempt in order, with the words each query wrote to `out`. The id is
  the term of `TXBEGIN` times 2^32 plus its log index.
- **The table.** The driver's side is a port of its own, `TxLog` (`lib/any/db/tx_log.snd`), so
  `Tx` and its drivers do not change:

  ```
  pub port TxLog {
      fn tx_log_record(tx: i64, id: i64, tape: i64[], n: i64) -> i64
      fn tx_log_resolve(conn: i64, id: i64, tape: i64[]) -> i64
  }
  ```

  `tx_log_record` writes the id and the results so far into `sond_tx_log` inside the open
  transaction, right before COMMIT; a failure there rolls the attempt back and is its commit's
  result. `tx_log_resolve` returns a committed id's record, or records atomically that the id never
  committed (so a commit of it still in flight fails on that row) and returns -1. When the
  database gives no answer it returns `TX_LOG_UNANSWERED` (-2), never -1, and the leader asks
  again. A replicated program with `use Tx` must also `use TxLog`; the program never calls these
  two itself (the replicated-mode check refuses it, since the provider reaches the database
  directly).
- **On PostgreSQL** (`lib/any/db/postgres/tx_log.snd`, on the connections of `tx_driver.snd`):
  `sond_tx_log (id bigint primary key, n bigint not null, tape bigint[] not null)`, made by the
  provider when it is missing. `tx_log_record` sends the table's `create table if not exists` and
  the insert of the record in one statement batch inside the open transaction; after an earlier
  failed statement it answers that statement's error and sends nothing. `tx_log_resolve` inserts
  the id with `n = -1` and `on conflict (id) do nothing`, so it waits for a commit of the id still
  in flight, then reads `n` and the words. The primary key decides: a commit that comes after the
  claim fails on the key (23505). Tested against a server by
  `lib/any/db/postgres/tx_log_pg_test.snd` (`ci/tx-pg-tests.sh`).
- **`tx_rows_ordered` is not intercepted.** The driver's runs on every replica; each row it locks
  is a `tx_lock_row`, which is on the tape. A driver whose `tx_rows_ordered` reaches the database
  by itself is refused in replicated mode (`compiler/tests/replicated_mode.rs`).
- **Failover.** A new leader that finds a `TXBEGIN` with no `TXEND`, which it did not append
  itself, calls `tx_log_resolve`: a committed id becomes a `TXEND` with its record and a successful
  COMMIT, and the attempt is replayed, not run again; an id that never committed becomes a `TXEND`
  of -1, which every replica skips, and the attempt is opened again under a new id; no answer
  appends nothing, and the leader asks again.
- **A leader that loses its leadership inside an attempt** rolls it back and exits (code 74), and
  replays from the log when it is started again.
- **Tests** (`compiler/tests/replicated_run.rs`, three replicas and a database driver kept in one
  file by the test): `a_transaction_runs_once_on_the_leader_and_replays_on_the_followers`,
  `killing_the_leader_between_commit_and_log_append_resolves_the_outcome` (the B5 criterion of
  §9), `killing_the_leader_before_its_commit_runs_the_transaction_again` and
  `a_database_that_gives_no_answer_is_asked_again`. The compile-time rules are in
  `compiler/tests/replicated_mode.rs`.

### 7.8 Part B error codes

| Code | Meaning |
|---|---|
| E2220 | outcome not consumed |
| E2221 | `return`/`break`/`continue` out of a transaction |
| E2222 | `rollback to` outside its savepoint |
| E2223 | `retry` on a nested transaction |
| E2224 | assignment to an outer variable in the body |
| E2225 | irreversible effect in the body |
| E2226 | spawn/par/fork in the body |
| E2227 | a lock escapes its transaction |
| E2228 | the query text already locks |
| E2229 | locks out of order |
| E2230 | `ensures` false at commit |
| E2231 | `retry` without a literal bound |

### 7.9 AST nodes (as built)

The nodes keep the names the parser tests look for, grouped under one variant of `Stmt` and one
of `Expr`, so that each of the passes that run after the rewrite has a single arm to declare it
never meets them:

- `Expr::Tx(TxExpr::Transaction(Transaction { name, conn, isolation, retry, ensures, body, line }))`,
  with `Isolation::{Default, ReadCommitted, RepeatableRead, Serializable}` and `retry: u32`
  (0 when there is no clause). A transaction is an expression, as §5 says, so it sits in
  `Expr`;
- `Stmt::Tx(TxStmt::Savepoint { name, body, line })`;
- `Stmt::Tx(TxStmt::Rollback(Option<Expr>, line))`;
- `Stmt::Tx(TxStmt::RollbackTo(name, line))`;
- `Stmt::Tx(TxStmt::AfterCommit(body, line))`;
- `Expr::Tx(TxExpr::ForUpdate { call, mode: LockMode::{Wait, NoWait, SkipLocked}, line })`.

`transaction::lower` runs right after parsing, and again first in `lower_program` for the
functions a provider splices in later; every later pass sees loops, `if`s and calls only.

## 8. Worked examples

### 8.1 Transfer between accounts, with retry

```sond
fn transfer(db: Db, from: i64, to: i64, amount: money<EUR>) -> TxOutcome {
    transaction tx in db isolation serializable retry 3 ensures { balanced(tx) } {
        // Locks in ascending key order: the prover sees `lo < hi`, so no deadlock between
        // two opposite transfers.
        let lo = if from < to { from } else { to }
        let hi = if from < to { to } else { from }
        let a = for update tx_row(tx, ACCOUNTS, lo)
        let b = for update tx_row(tx, ACCOUNTS, hi)
        let src = if from < to { a } else { b }
        if balance(src) < amount { rollback 1 }
        tx_add(tx, from, 0.00 EUR - amount)
        tx_add(tx, to, amount)
        after commit {
            notify_transfer(from, to, amount)     // an email: legal only here
        }
    }
}
```

### 8.2 Order with stock decrement under `for update`

```sond
fn place_order(db: Db, sku: i64, qty: i64, price: money<EUR>) -> TxOutcome {
    transaction tx in db {
        let stock = for update tx_row(tx, STOCK, sku) nowait
        if stock_qty(stock) < qty { rollback 2 }
        tx_set_stock(tx, sku, stock_qty(stock) - qty)
        savepoint loyalty {
            // Points are optional: a failure here must not lose the order.
            if tx_add_points(tx, customer, qty) < 0 { rollback to loyalty }
        }
        tx_insert_order(tx, sku, qty, price * qty)
    }
}
```

`nowait` turns waiting for a lock that someone else holds into an immediate error. A checkout
page then answers "try again" instead of hanging.

### 8.3 Invoice with tax spread over its lines

See §3.8. Inside a transaction, the tax shares are written with `tx_exec`, and the invoice number
is taken from a sequence in the same transaction, so a rollback leaves no gap in the numbering
policy that the sequence implements.

### 8.4 Retry on serialization failure

```sond
fn book_seat(db: Db, seat: i64) -> i64 {
    let o = transaction tx in db isolation serializable retry 5 {
        if seat_taken(tx, seat) { rollback 1 }
        tx_take_seat(tx, seat)
    }
    match o {
        Committed => 0
        RolledBack(code) => code
        Exhausted => 503          // 6 attempts lost the race: tell the client to come back
        Failed(code) => 500
    }
}
```

## 9. Phased plan and test criteria

| Phase | Content | Done when |
|---|---|---|
| **A1 (done)** | `money<C>`, literals, same-currency `+ -` and comparisons, `* int`, bridges, E2201-E2210, `decimal.snd`, `money.snd` | `compiler/tests/money_type.rs`, `lib/any/decimal_test.snd` and `lib/any/money_test.snd` green; full suite with no regression |
| A1b (built) | trap on overflow of `+ - *` and unary `-` on money (a jump on the overflow flag over a trap) | `compiler/tests/money_type.rs`: add, sub, mul and neg past the edges die by SIGILL, also in a `wrapping fn`; arithmetic up to both edges runs |
| A2 | typed library signatures (`allocate` taking `money<C>`) once there are generics over the currency; `fmt`/`parse` with the currency; a `rate<A,B>` type | `money_allocate(10.00 EUR, ...)` compiles with no bridge |
| A3 | JSON and PostgreSQL NUMERIC codecs | round trip of the edge values (MIN, MAX, scale 0 and 4) |
| **B1 (done)** | parser and AST for §5 | every `#[ignore]` test in `compiler/tests/transaction_syntax.rs` passes and loses its attribute |
| **B2 (done)** | desugaring and the checks E2220-E2224 | a sondc refusal test per code; a fake `Tx` driver records begin/commit/rollback order |
| **B3 (done)** | E2225-E2229 (effects, concurrency, locks) | refusal tests; a two-transaction deadlock test resolved by retry |
| **B4 (done)** | PostgreSQL driver; `ensures`; retry against a real server | the 4 examples of §8 run against PostgreSQL in CI |
| **B5 (done)** | replicated mode (§7.7) | failover test: kill the leader between COMMIT and log append, the new leader resolves the outcome |

## 10. Limits of phase 1, as built

- **Operators trap, in the binary only.** Since A1b an overflowing `+ - *` or unary `-` on an amount
  stops the program. The prover does not yet prove the absence of that trap.
- **The checker fails open on `Unknown`.** An amount reached through something it cannot infer
  (an untyped slice element, a generic container) escapes the rules. The checker's policy since
  the pointer pass has been that a false refusal is worse than a missed one.
- **Amounts in arrays.** Arrays of amounts are `i64[]` with `money_minor` on the way in.

### 10.1 Limits of part B, as built (B1-B5)

- **Built:** the rewrite of §6 with retry, backoff, `Exhausted` and `Failed`; savepoints and
  `rollback to`; nested transactions as anonymous savepoints; `after commit`, run once after a
  successful commit; `ensures`, checked right before `COMMIT` and yielding `Failed(2230)`; `for
  update tx_row(tx, QUERY, key)` lowered to `tx_lock_row` with its mode; the refusals E2220,
  E2221, E2222, E2223, E2224, E2226, E2228 and E2231. Tests: `compiler/tests/transaction_syntax.rs`,
  `compiler/tests/transaction_lowering.rs` (a fake driver records the order of its calls) and
  `lib/any/db/tx_test.snd`.
- **Built in B3:** E2225, E2227 and E2229, with `#[effect(reversible)]`, `#[idempotent]` and
  `#[lock_rank(N)]`, and `tx_rows_ordered`, a method of the `Tx` port each driver writes with the
  helpers `tx_key_after` and `tx_spread` (a library function cannot call a port's method); a deadlock reported at commit is retried (tests in
  `compiler/tests/transaction_lowering.rs`).
  - E2225 follows calls by name from the body. A `syscall` is irreversible unless it is one that
    acts only inside the process (memory, clocks, its own identity, waiting, `read`), known by its
    `SYS_*` name or, for a bare number, its x86-64 Linux number. A call through a method or a
    function value, and the body of a generic function, are not followed. A channel send is a call
    of `send`. The methods of `Tx` are the transaction's own connection and are not followed.
  - E2227 tracks the names bound to `for update` and the names bound to them in turn. A lock is
    refused in an `after commit` block, in the code of a `rollback`, and stored in a variable
    declared outside the nested transaction that took it; storing it outside the outermost
    transaction is E2224, and `return` is E2221.
  - E2229 refuses only an order that is known to be wrong: on one query, a literal key after a
    larger one, `k + a` after `k + b` with `a < b`, or two variables locked in one order where the
    same function also locks them in the other; across query constants, a lower `#[lock_rank]`
    after a higher one. The prover is not asked whether keys ascend: an order the compiler cannot
    read compiles, and a deadlock between such locks is left to the retry (§7.5).
- **Built in B4:** `lib/any/db/postgres/tx_driver.snd`, the `Tx` driver over the wire protocol of
  `client.snd`. `pgtx_handle(conn)` registers a connection. The first failed statement of a
  transaction is kept, the statements after it are not sent, and `tx_commit` rolls back and answers
  it, so 40001 and 40P01 met by any statement reach the retry; `rollback to` a savepoint forgets
  it. Statement parameters are integers sent as text; `tx_lock_row` appends the locking clause and
  answers the first column of the row as an integer (-1 when no row was locked); `tx_query` writes
  the rows' columns as integers into `out` and answers the row count, or 0 minus the error.
  `lib/any/db/postgres/tx_pg_test.snd` runs §8.1 to §8.4 and a two-connection deadlock against
  PostgreSQL (`ci/tx-pg-tests.sh` installs and starts the server).
- **Built in B5:** replicated mode, see §7.7.
- **Built in B5:** the `TxLog` provider for PostgreSQL, `lib/any/db/postgres/tx_log.snd` (§7.7).
- **Not built:** the static proof of `ensures`. `for update` returns the driver's `i64`, not a
  `Locked<T>`; the driver reads cells as integers only. A replicated program cannot open its
  PostgreSQL connection yet: `pgx_connect` reaches the kernel and is not intercepted (RFC-0018
  §8), so the provider is tested outside replicated mode.
- **Nested transactions are found by name.** A transaction whose `in` names an enclosing
  transaction is nested; any other transaction inside a body is refused. There is no `Conn` type
  distinct from `Tx` yet.
- **`after commit` sits at the top level of the body or under an `if`.** Inside a loop, a
  savepoint or a nested transaction it is refused, until the order of a queue filled by a loop is
  decided.
- **`break` and `continue` do not leave a savepoint block**: E2221 applies to its edge as to a
  transaction's.

## 11. Out of scope

- Exchange-rate sources and storage.
- Accounting rules: chart of accounts, double-entry ledgers. A library on top of this RFC owns
  them.
- Display formats specific to a locale.
- Cryptocurrency amounts with more than 18 decimal digits (RFC-0023's two-word decimals).
- Distributed transactions across two databases (2PC). One transaction talks to one database.
- An ORM. Queries are SQL strings checked by the driver.

## 12. Alternatives rejected (summary)

| Alternative | Why not |
|---|---|
| Float or a decimal float for money | inexact; this is the bug class the RFC exists to close |
| The currency as a run-time field | checked late, in production; costs a word and a branch per operation |
| `/` with a default rounding | hides who keeps the remainder; rounding rules differ by law and by contract |
| An error value on `+` | noise that gets unwrapped without thought; a trap plus the DB rollback is safer |
| Saturating arithmetic | turns a bug into a plausible wrong figure |
| Implicit rollback on `return` | commit would depend on syntax, and a refactor could lose writes silently |
| Manual `begin`/`commit` calls | a path that leaves a transaction open stays possible |
| Random jitter in retry | breaks replica determinism |
| New AST nodes for money in phase 1 | 31 exhaustive matches to touch and port, for no gain over a typed cast that only the parser can write |

## 13. Open decisions (not decided here)

Testing found 3 rules that this RFC leaves open. Each one
changes amounts at the cent level, so each needs an explicit decision before the typed library
(phase A2) fixes an API around it.

1. **Default rounding mode.** Today every function that rounds takes a mode argument, and there
   is no default. The options are:
   - keep it that way;
   - give a per-program or per-module default (with `RoundHalfEven` or `RoundHalfUp` as the
     candidates);
   - give a per-currency or per-jurisdiction default.
2. **VAT per line or per rate group.** One option computes and rounds the tax on each invoice
   line, then sums the rounded taxes. The other sums the net amounts that share a rate, then
   computes and rounds the tax once per group. The two can differ by a few cents on the same
   invoice. Tax authorities and invoicing standards differ on which one is required. §3.8 shows
   the per-invoice form, which is not the only one in use.
3. **Discount per unit or on the line total.** One option rounds the discounted unit price and
   multiplies it by the quantity. The other applies the discount to the line total and rounds
   once. The results differ when the quantity is above 1 and the discounted unit price is not a
   whole number of minor units.

# RFC-0032: SIMD for exact decimals

| Field       | Value |
|-------------|-------|
| RFC         | 0032 |
| Status      | **ACCEPTED (design). Not implemented.** The questions of section 7 are resolved. No prototype was built; every speed-up figure below is an estimate derived from instruction counts and is marked as such. |
| Date        | 2026-12-22 |
| Authors     | Sond contributors |
| Motivation  | Business programs spend their time in bulk operations over columns of amounts: totals, VAT over every line, rescaling, weighted sums, minimum and maximum, sums per group. Sond's decimal core is exact and scalar. This RFC makes those bulk operations run on vector registers without changing a single result. |
| Related     | RFC-0022 (money, the decimal core, overflow), RFC-0023 (`decimal<P,S>`), RFC-0003 (target profiles), RFC-0010 (spawn, par, races), RFC-0013 (arenas), RFC-0018 (replicated mode), RFC-0025 (unsafe files), RFC-0026 (pointers), RFC-0027 (multiple return values), RFC-0029 (generics), `docs/perf-simd.md`, `docs/perf-intrinsics-and-register-allocation.md` |

## 1. Goal and non-goals

### 1.1 Goal

Bulk operations over arrays of exact decimals, at vector speed, **bit-identical to the scalar
path** for every input, including the inputs that fail:

- sum of a column, and partial sums that can be merged (for `par` and for streaming);
- minimum, maximum, comparison of a column against a value or against another column;
- multiplication of a column by an integer constant (`amount * qty`, checked);
- a rational rate applied to a column (VAT, a percentage, a discount), with one rounding per
  element, `round(x * num / den)`, or one rounding of the exact total;
- rescaling a column (`dec_rescale` per element) with any of the eight rounding modes;
- dot product and weighted totals, rounded once at the end or once per element;
- sums per key (group by a small integer key: a tax class, a department).

### 1.2 Non-goals

- **No change of semantics.** The representation (an i64 count of units at a scale the caller
  keeps), the eight rounding modes and the error codes of `lib/any/decimal.snd` stay as they are.
  A bulk function returns, for every element, exactly what the existing scalar function returns
  for that element.
- **Overflow stays a defined, checked outcome.** The language operators on `money<C>` keep
  trapping (RFC-0022 section 3.4); the library keeps returning `DEC_OVERFLOW`. No bulk function
  wraps or saturates.
- **No binary floating point**, not even as an internal estimator corrected afterwards
  (RFC-0022 section 1, rule 1). Section 2.5 explains why the estimator trick is rejected.
- **No new syntax.** The surface is a library plus two small additions to the existing vector
  types (section 3.4).
- **No intrinsics in user files.** Programs call the library; they never write lane-level
  multiply or reciprocal code themselves (section 3.3).
- **No auto-vectorisation** (section 3.2).
- **No constant-time promise.** The vector types of `docs/perf-simd.md` are constant-time by
  construction; the kernels of this RFC branch per block on the data (section 2.4) and do not
  claim it. Decimal amounts are not secrets.

## 2. Representation analysis

### 2.1 What the language uses today (verified in the source)

| Where | Representation | Rounding |
|---|---|---|
| `money<C>` (`compiler/src/money.rs`) | one i64 of minor units; the currency and its exponent are in the type; `lower_money` erases the type and turns `+ - *` and unary `-` into `__money_add/sub/mul/neg` | none in the operators; division only through the library |
| `decimal<P,S>` (`compiler/src/fixed.rs`) | one i64 of units of 10^-S, `1 <= P <= 18` (`MAX_PRECISION`); the pass erases the type to `i64` | `narrow`, `mul`, `div`, `rescale` call `lib/any/decimal_field.snd` |
| decimal core (`lib/any/decimal.snd`) | an i64 value; the scale is kept by the caller, 0..18 (`DEC_MAX_SCALE`) | eight modes, `enum Rounding` |
| test-time evaluator (`compiler/src/decimal.rs`, used by `compiler/src/eval.rs`) | i128 mantissa plus a u32 scale | half-up with ties away from zero, the library's `RoundHalfUp` (section 8, item 1) |

So the run-time format is **one signed 64-bit integer per value**, the scale is a property of the
column (the type, or the caller's parameter), and every product and quotient goes through the
exact 128-bit path of `dec_muldiv_round`: `mulhi_u64` and `mullo_u64` of the magnitudes, then
either the machine division (when the high word is 0 and the low word is below 2^63) or a
restoring long division of 64 steps, then one rounding from the quotient's parity and
`dec_half_cmp(rem, md)`. There is no i128 type (RFC-0023 caps P at 18).

A column is therefore an `i64[]` slice (RFC-0022 section 10: "Arrays of amounts are `i64[]` with
`money_minor` on the way in"). That is the unit of work of every bulk function here.

### 2.2 Lane layouts

| ISA | register | i64 lanes | in the compiler today |
|---|---|---|---|
| x86-64 SSE up to SSE4.2 | 128-bit | 2 | yes: `u64x2`, every function without a feature (`compiler/src/codegen/vector.rs`) |
| x86-64 AVX2 | 256-bit | 4 | yes: `u64x4`, inside `#[target_feature(avx2)]` (`TARGET_FEATURES` in `compiler/src/vector.rs`) |
| x86-64 AVX-512 | 512-bit | 8 | no target feature exists |
| AArch64 NEON | 128-bit | 2 | yes: the 128-bit types (`compiler/src/codegen/neon.rs`) |
| AArch64 SVE / SVE2 | 128 to 2048-bit | 2 to 32 | no target feature exists |

Every layout is the obvious one: one value per 64-bit lane, the column loaded with
`u64x2_load(xs, i)` / `u64x4_load(xs, i)` from the `i64[]` view, whose bounds the checker proves
as it proves `xs[i]` and `xs[i + 3]` (`vector_access` in `compiler/src/check.rs`). No packing of
narrower values: a column whose values all fit in 32 bits is a *run-time* property of a block,
used by the fast paths of section 2.4, never a different storage format.

### 2.3 Additions and exact sums: 128-bit accumulators

A sum of i64 values is exact in 128 bits for any column shorter than 2^64. Each lane keeps a
two-word accumulator `(lo, hi)`:

```
lo' = lo + x                           (wrapping 64-bit add)
c   = all-ones where lo' < x unsigned  (the carry out of the low word)
s   = all-ones where x < 0             (the sign extension of x into the high word)
hi' = hi + s - c                       (s is -1 for a negative x, c is -1 for a carry)
```

On AVX2 that is `vpaddq`, two `vpcmpgtq` (each with a sign-bit `vpxor` when the lanes are
unsigned, section 3.4), `vpaddq`, `vpsubq`: 5 to 7 instructions per 4 values, no branch. At the
end the lanes are folded into one 128-bit value with `addc_u64` and the result is `DEC_OVERFLOW`
exactly when it does not fit an i64. The order of the additions does not matter, which is what
makes lanes, blocks and `par` peers legal (section 3.5).

An alternative split (accumulate the low 32 bits and the high 32 bits of each value in separate
64-bit lanes, and count the negatives) costs the same 5 to 6 instructions and is kept as an
implementation choice, decided by measurement.

Minimum, maximum and comparisons need no wider state: `vpcmpgtq` plus `vpblendvb` (or the
existing `vselect`) per vector. AVX2 has no 64-bit `vpminsq`/`vpmaxsq` (those are AVX-512).

### 2.4 Multiplication: the hard part

No x86 vector instruction before AVX-512 multiplies 64-bit lanes, and none at all gives the high
half of a 64x64 product. NEON has no 64-bit lane multiply either. What exists:

| ISA | widest lane multiply | the operation this RFC needs |
|---|---|---|
| SSE4.1 / AVX2 | `pmuludq` / `vpmuludq` (u32 x u32 -> u64), `pmuldq` (signed) | `vmul_even` exposes `pmuludq` today |
| AVX-512DQ | `vpmullq` (low 64 bits only) | no high half |
| AVX-512 IFMA | `vpmadd52luq` / `vpmadd52huq` (52 x 52 -> 104 bits) | a 128-bit product from 3 limbs |
| NEON | `umull` / `smull` (32 x 32 -> 64) | `vmul_even` lowers to `xtn` + `umull` |
| SVE2 | `mul`, `umulh`, `smulh` on 64-bit lanes | the full 128-bit product in 2 instructions |

Options for the 64x64 -> 128 product on AVX2, each kept exact:

1. **Decomposition into 32-bit halves.** Work on magnitudes, as `dec_muldiv_round` does
   (`dec_mag`), so only the unsigned `pmuludq` is needed. Four `vpmuludq` plus about 8 shifts,
   masks and adds give the 128-bit product: about 12 instructions per 4 lanes, against one
   `mulq` per value in scalar code. On AVX2 this is roughly break-even.
2. **Block fast path on small magnitudes.** Before a block, check with one `vpcmpgtq` against a
   splatted bound that every lane is below a limit that makes the product fit in 64 bits
   (`|x| <= floor((2^63 - 1) / |k|)` for `x * k`, `|a|, |b| < 2^31` for a dot product). If the
   whole block passes, one or two `vpmuludq` give the exact product; if any lane fails, the
   block is handed to the scalar code. Both paths are exact, so the result is identical by
   construction; the choice changes only the speed. Realistic business columns (amounts below
   21 million in cents, quantities below 2^31) take the fast path.
3. **A constant multiplier known per call.** VAT, a percentage, a rescale by 10^k: the
   multiplier and the divisor are the same for the whole column, so everything derived from them
   (the bound of option 2, the reciprocal of section 2.5) is computed once per call, in scalar
   code, with the exact core.
4. **Wider ISAs.** AVX-512 IFMA and SVE2 do the 128-bit product natively. They are where the
   multiply-heavy kernels pay off; neither is a target feature of the compiler today (phase 3).

Chosen: 2 plus 3 for phase 2 on AVX2, with 1 only where a measurement shows it beats the scalar
block fallback; 4 decided after phase 2's measurements (resolved question 5).

Checked overflow of a product: for `x * k` the bound check of option 2 *is* the overflow check
(a lane above the bound goes to the scalar code, which returns `DEC_OVERFLOW` exactly as
`dec_mul` does). For `round(x * num / den)` the product never overflows (it is formed in 128
bits); only a quotient outside the i64 range is an error, as in `dec_muldiv_round`.

### 2.5 Division and rounding by a constant

The scalar core divides with the hardware divider or with 64 single-bit steps. Neither exists as
a vector instruction. A division by a divisor `d` fixed for the whole call is a multiplication by
a reciprocal:

- `q = mulhi(n, m) >> l`, with `m` and `l` chosen for `d` and for the dividend range by the
  Granlund-Montgomery construction (the condition is an integer inequality on `m * d - 2^(64+l)`
  that is checked, not assumed, when `m` is computed);
- `r = n - q * d` in wrapping 64-bit arithmetic, exact because the true remainder is below `d`;
- the rounding bump from the sign, the parity of `q` and the comparison of `r` with `d - r`,
  exactly the inputs of the scalar `dec_round_bump`, as lane masks; the mode is fixed per call, so
  the kernel is one of eight specialisations chosen before the loop.

The fast path covers a block whose 128-bit products have a zero high word (for VAT, `num <=
10^4` makes that every `|x| < 1.8 * 10^15`); any other block goes to the scalar core.

`m` is computed at run time, once per call, in scalar code with `mulhi_u64` and `addc_u64`, so no
table of constants has to be trusted. The rescale divisors 10^1 to 10^18 additionally get a
compile-time test over every `k` (section 5.1).

On AVX2 `mulhi(n, m)` is emulated with four `vpmuludq`: about 17 instructions, and about 40 for
the whole divide-and-round per vector of 4 lanes. A scalar loop that uses the same reciprocal
(`mulhi_u64` is one `mulq`) needs about 15 instructions per value. **Estimate (not measured):**
the reciprocal alone, in scalar code, is several times faster than the per-element core
(`dec_muldiv_round` pays a hardware divide or 64 loop steps per value), and the AVX2 kernel adds
only 1.0x to 1.4x on top of it. Phase 2's acceptance rule follows from this (section 6).

*Rejected:* a binary floating-point estimate of the quotient corrected with an exact integer
remainder. It can be made bit-exact, but it puts floats on the money path that RFC-0022 forbids,
and AVX2 has no 64-bit integer to double conversion anyway (that is AVX-512DQ).

### 2.6 Overflow detection in lanes

Overflow is never a per-lane trap. Each kernel computes an error mask per block, ORs it into a
sticky mask, and the result reports it:

| Operation | overflow is | detected by |
|---|---|---|
| sum | the exact 128-bit total outside i64 | the final fold (section 2.3) |
| `x * k` | the magnitude of x above the precomputed bound | the block check of section 2.4; the scalar code then yields `DEC_OVERFLOW` for that element |
| `round(x * num / den)`, rescale | the quotient outside i64, or a bump past the maximum | the block range check plus the scalar code for the rare lanes outside it |
| dot product | the final rounded value outside i64 | the fold of a 192-bit accumulator |

## 3. Source-level surface

### 3.1 The surface: an explicit library, `lib/any/decimal_bulk.snd`

A new library beside `decimal.snd`, built on it (it includes `decimal.snd`; `decimal.snd` does not
name it). Every function takes columns as `i64[]` of units at a scale the caller keeps, as the
core does, and every function is total: errors are values.

```sond
// An exact partial sum: a 128-bit two's complement value in two words.
struct DecAcc { lo: i64, hi: i64 }

// The outcome of an element-wise operation over a whole column.
//   err    DEC_OK, or the error of the element at index `first`
//   first  the lowest index whose element failed, or -1
//   failed how many elements failed (each of them is written as 0 in `out`)
struct DecBulk { err: i64, first: i64, failed: i64 }

pub fn dec_acc_zero() -> DecAcc
pub fn dec_acc_add(acc: DecAcc, xs: i64[]) -> DecAcc            // exact, cannot overflow
pub fn dec_acc_merge(a: DecAcc, b: DecAcc) -> DecAcc            // exact, order-free
pub fn dec_acc_value(acc: DecAcc) -> DecResult                  // DEC_OVERFLOW outside i64
pub fn dec_sum(xs: i64[]) -> DecResult                          // dec_acc_value(dec_acc_add(zero, xs))

pub fn dec_min(xs: i64[]) -> DecResult                          // DEC_BAD_INPUT when empty
pub fn dec_max(xs: i64[]) -> DecResult
pub fn dec_count_above(xs: i64[], t: i64) -> i64                // how many x > t
pub fn dec_cmp_each(a: i64[], b: i64[], out: i64[]) -> DecBulk  // -1, 0, 1 per element, same scale

pub fn dec_mul_int_each(xs: i64[], k: i64, out: i64[]) -> DecBulk                    // x * k, as dec_mul
pub fn dec_muldiv_each(xs: i64[], num: i64, den: i64, mode: Rounding, out: i64[]) -> DecBulk
pub fn dec_rescale_each(xs: i64[], from: i64, to: i64, mode: Rounding, out: i64[]) -> DecBulk

// sum of a[i] * b[i] (scales sa + sb), narrowed to `scale` and rounded ONCE at the end
pub fn dec_dot(a: i64[], sa: i64, b: i64[], sb: i64, scale: i64, mode: Rounding) -> DecResult
// sum of round(a[i] * b[i] to `scale`): the per-line rule
pub fn dec_dot_each_rounded(a: i64[], sa: i64, b: i64[], sb: i64, scale: i64, mode: Rounding) -> DecResult

// a rate over a whole column, both ways:
// round(sum(xs) * num / den), the exact total rounded ONCE at the end
pub fn dec_sum_muldiv(xs: i64[], num: i64, den: i64, mode: Rounding) -> DecResult
// sum of round(x * num / den), each element rounded, the rounded values summed exactly
pub fn dec_muldiv_each_sum(xs: i64[], num: i64, den: i64, mode: Rounding) -> DecResult

// out[k] is the exact sum of the xs whose key is k; a group that does not fit is 0 with
// err[k] = DEC_OVERFLOW. A key outside 0..out.len makes the call return DEC_BAD_INPUT.
pub fn dec_group_sum(xs: i64[], keys: i64[], out: i64[], err: i64[]) -> i64
```

The money layer gets thin wrappers with the names of `lib/any/money.snd`
(`money_tax_each(net, rate_num, rate_den, mode, out)` is `dec_muldiv_each`, `money_tax_total` is
`dec_sum_muldiv`, `money_tax_each_sum` is `dec_muldiv_each_sum`, and so on). Every operation that
rounds over a column comes in both forms, rounded once at the end and rounded per element, and the
name of the function says which one a call applies (resolved question 10).

**The rules every function keeps:**

- **Element-wise results are independent of each other.** `out[i]` is the scalar core's value
  for element `i`, or 0 when that element fails (the convention of every `DecResult`), whatever
  happens to the other elements. `DecBulk` reports the lowest failing index and the count. So
  the result does not depend on lane order or on where blocks start.
- **Sums are exact sums.** `dec_sum` fails only when the exact final total does not fit an i64,
  whatever the intermediate totals were: each lane keeps a 128-bit accumulator, so the result does
  not depend on the order of the additions (resolved question 1; section 8, item 2, explains how
  this differs from a loop of trapping `+`).
- **Each function has a scalar reference** (`dec_sum_ref`, `dec_muldiv_each_ref`, ...), written
  with the core functions in the most direct way, exported for tests and for builds without
  vectors (section 4.2). The vector kernels are measured against it, never the other way round.
- **Scales:** a column has one scale. Two-column operations require the same scale (`dec_cmp_each`)
  or take both scales explicitly (`dec_dot`, as `dec_mul_p` in `decimal_field.snd` does). A
  scale outside 0..18, or a shift past 18 digits, is `DEC_BAD_SCALE`, as in the core.
- **Lengths:** two-column operations require equal lengths and `out.len >= xs.len`, otherwise
  `DEC_BAD_INPUT`.

**Why a library is the right surface:**

- The kernels are ordinary Sond. The vector types are already safe: a load or store goes through
  a typed view whose bounds are proven, a vector never lives in memory a program can address, and
  the AVX2 code is reached only under `if cpu_has_avx2()`. Nothing in them needs RFC-0025's
  `unsafe` file, except the overlap test of section 3.5.
- The source of the 128-bit kernels compiles unchanged to NEON (section 4.1), so one file serves
  both architectures.
- A call names the rule it applies (`dec_dot` versus `dec_dot_each_rounded`), which is the
  property RFC-0022 asks of every rounding.
- It ships without touching the code generator beyond section 3.4.

### 3.2 Rejected: auto-vectorisation of loops

A loop such as `for x in xs { total = total + x }` over `money<EUR>` cannot be vectorised without
changing its meaning: the `+` traps at the first *prefix* that overflows, and lanes reorder the
prefixes. A vectoriser would have to prove that no prefix overflows, or change the trap into the
exact-sum rule, which is a language change. Besides, the x86-64 backend has no IR
(`docs/perf-intrinsics-and-register-allocation.md`, "There is no IR"): a loop vectoriser is a
project of its own. The compiler does not vectorise loops of decimals; bulk speed comes from the
library only. Any later proposal to vectorise loops would need an RFC of its own, and could only
cover loops whose meaning does not depend on order (the same commutative-monoid rule `par(+)`
already applies, `Stmt::ParReduce` in `compiler/src/ast.rs`).

### 3.3 Rejected: intrinsics in user files

Exposing `pmuludq`-style intrinsics to programs, in unsafe files or anywhere else, would give
nothing the existing vector types do not already give safely (`vmul_even` is `pmuludq`), and would
push every business program that wants speed into an unsafe file. No new intrinsic is added: the
kernels are written in the library with the vector types of section 3.4, and the library keeps the
unsafe surface at one function (section 3.5).

### 3.4 Two additions to the vector types (the minimal set)

Both follow the rule of `docs/perf-simd.md`: only operations every target does in one or two
instructions.

1. **Signed 64-bit lanes, `i64x2` and `i64x4`.** Today the 64-bit lane is only `u64`
   (`enum Lane` in `compiler/src/vector.rs`), and `vcmpgt` on it XORs both sides with the sign
   bit to compare unsigned. The kernels compare signed values all the time, and `pcmpgtq`,
   `vpcmpgtq` and NEON `cmgt .2d` are signed natively, so the signed lane is the cheaper one.
   Operations: `+ - & | ^ ~`, unary `-`, `vcmpeq`, `vcmpgt`, `vselect`, `vlane`, `vwith_lane`,
   splat, load, store, `as`. **Refused:** `>>` on 64-bit lanes (no arithmetic 64-bit shift before
   AVX-512; the kernels use `vcmpgt(zero, x)` for a sign mask) and `*` (as on `u64` lanes).
2. **`vany(m) -> bool`:** true when any bit of the mask is set (`ptest` / `vptest`, NEON `umaxv`
   or `addp` + `fmov`). It is what lets a block fall back to scalar code with one branch, and
   what turns a sticky error mask into a result. The branch is in the scalar code that consumes
   the bool; the vector lowering itself stays branch-free.

No new multiply is needed: working on magnitudes, as the core does, keeps `vmul_even` on `u32`
lanes sufficient. A signed `vmul_even` (`pmuldq`, `smull`) on new `i32` lanes would save the
sign handling (about 3 instructions per block) and is left as a possible later addition.

### 3.5 Composition with the rest of the language

- **Arenas (RFC-0013).** A column allocated in `arena name { .. }` is passed to the functions
  like any slice; they store nothing and return only values, so the escape check has nothing to
  refuse.
- **Stack arrays `T[n]`.** A fixed view `let col: i64[512]` is passed as `col[0:n]`.
- **`par` and `spawn` (RFC-0010, `compiler/src/races.rs`).** The functions only read their input
  slices and only write `out` (and `err`). Read-only sharing is free in the race analysis, and
  sub-slices with bounds that order them are disjoint, so a column is split across threads with
  `let a ~~ b = par dec_acc_add(dec_acc_zero(), xs[0:h]) ~~ dec_acc_add(dec_acc_zero(), xs[h:n])`
  and merged with `dec_acc_merge`. Because the sum is exact and order-free, the merged result is
  the same for any split and any schedule, which is RFC-0018's determinism requirement.
  `par(+)` on the raw words is not used: it would wrap.
- **Ownership and aliasing.** Inputs are read-only. `out` may be the same slice as the input
  (in place, every element is read before it is written in the same block) or a disjoint one.
  A *partial* overlap (`out` is `xs[1:]`) would make the scalar order and the block order give
  different results, so it is refused at run time with `DEC_BAD_INPUT`. A normal file cannot
  compare addresses (RFC-0028 removed `int_from_ptr`), so the test is one function in a one-function
  unsafe file, `decimal_bulk_overlap.snd`, that takes `ptr_of` of both slices and compares them as
  `*i64` pointers (RFC-0026 section 3: `p - q` counts elements). This is the pattern RFC-0025
  section 5 already uses for a pointer kept as a word.
- **Transactions (RFC-0022 part B).** The functions are pure computation with no effect, so they
  are legal inside a transaction body.

## 4. Target selection and fallback

### 4.1 How the target is chosen

The project selects SIMD per function and checks it per call, not through RFC-0003's profiles
(which say nothing about instruction sets, see section 8):

- a function without a feature uses the 128-bit types: legacy SSE up to SSE4.2 on x86-64 (every
  64-bit lane compare is `pcmpgtq`, which is SSE4.2), NEON on AArch64;
- `#[target_feature(avx2)]` functions use the 256-bit types and are called only under
  `if cpu_has_avx2()`, whose answer is cached after the first CPUID (`sond_avx2_cache` in
  `compiler/src/codegen/vector.rs`);
- on AArch64 an avx2 function is a trap stub and `cpu_has_avx2()` is 0 (`compiler/src/codegen/neon.rs`).

Every public function of the library is therefore:

```sond
pub fn dec_acc_add(acc: DecAcc, xs: i64[]) -> DecAcc {
    if cpu_has_avx2() {
        dec_acc_add_avx2(acc, xs)      // 4 lanes; takes and returns integers only
    } else {
        dec_acc_add_v128(acc, xs)      // 2 lanes: SSE4.2 on x86-64, NEON on AArch64
    }
}
```

An AVX2 kernel cannot return a 256-bit value to its caller, so it folds its lanes before
returning, into a struct or a multiple return (RFC-0027).

A sketch of the 2-lane exact-sum kernel, written with the additions of section 3.4 (not compiled;
the shape the implementation starts from):

```sond
fn dec_acc_add_v128(acc: DecAcc, xs: i64[]) -> DecAcc {
    let zero = i64x2_splat(0)
    let mut lo = zero
    let mut hi = zero
    let mut i = 0
    for i + 1 < xs.len {
        if i >= 0 && i + 1 < xs.len {             // the guard the bounds checker proves the load from
            let x = i64x2_load(xs, i)
            let s = vcmpgt(zero, x)               // -1 where x < 0
            let n = lo + x
            let c = vcmpgt((x as u64x2), (n as u64x2)) as i64x2   // -1 where the low word carried
            lo = n
            hi = hi + s - c
        }
        i = i + 2
    }
    // fold the two lanes and acc with addc_u64, then the scalar tail with the same rule
    dec_acc_fold_tail(acc, vlane(lo, 0), vlane(hi, 0), vlane(lo, 1), vlane(hi, 1), xs, i)
}
```

### 4.2 Scalar fallback

- The reference functions (`*_ref`) are the fallback and the oracle at once.
- A build that must not touch vector registers (a kernel module, where the vector state is not
  saved; PIC16, which has none; any freestanding target that does not save it) uses the
  references only. The library declares `feature dec_scalar_only;` and gates the vector kernels
  and the dispatch with `#[feature(!dec_scalar_only)]` (conditional compilation as documented in
  `docs/implemented-language-surface.md`). When RFC-0003's `kernel` profile is enforced it sets
  this switch by itself (resolved question 8; RFC-0003 section 3.1).
- Tails (the last `len % lanes` values) and blocks that fail a fast-path check run the reference
  code for those elements only, so every element of every column has one meaning.

### 4.3 How the tests prove lane-versus-scalar equivalence

Every kernel is reachable on its own (`dec_acc_add_v128`, `dec_acc_add_avx2` under the guard), so
a test runs the reference, the 128-bit kernel and the AVX2 kernel on the same input and asserts
the same words, the same `DecBulk` and the same `DecResult.err`. On a CPU without AVX2 the AVX2
comparison is skipped and says so; a CI job on an AVX2 machine runs with a switch that turns that
skip into a failure (the way the AArch64 tests already turn a missing cross toolchain into a
failure when required). AArch64 runs the same file under `qemu-aarch64`, as
`compiler/src/codegen/neon_tests.rs` does.

The input families:

- **lengths** 0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 32, 33 and a long one; **offsets**: the
  same column passed as `xs[1:]`, `xs[2:]`, `xs[3:]`, so loads are unaligned and tails vary;
- **values**: 0, 1, -1, `i64::MAX`, `i64::MIN`, `MIN + 1`, plus and minus 2^31, 2^32 - 1, 2^32,
  2^63 / k and one past it for the multiply bounds, the fast-path bounds and one past them;
- **sums**: totals exactly at `MAX` and `MIN`, one past each, built from many elements;
  cancellation (`MAX, MAX, -MAX, -MAX`), which is exact under the rule of section 3.1;
- **rounding**: every mode on exact ties, one unit below and above a tie, negative ties, zero
  remainders, `RoundExact` on exact and inexact elements in the same column;
- **scales**: rescale between every pair in 0..18 that the core accepts, a shift past 18
  (`DEC_BAD_SCALE`), and dot products with `sa != sb`;
- **errors mixed in**: a column where elements 3 and 7 overflow and the rest do not (the
  `DecBulk` must say first 3, failed 2, and the other `out` values must equal the reference);
- **random columns** from a fixed-seed generator (the `lcg_next` pattern of
  `lib/any/money_test.snd`), a few thousand per kernel, biased toward the boundaries above.

## 5. Verification

### 5.1 What the prover can carry, and what it cannot

The verifier (`compiler/src/verify.rs`) evaluates straight-line bodies over integer add, sub, mul
and comparisons, and leaves loops and calls to run-time checks; quantifiers range over literal
ranges of at most 256 values (`compiler/src/quantifiers.rs`). It has no model of vector values
and no 128-bit arithmetic. So:

- **Proven at compile time, as today:** every vector load and store is in bounds (the bounds
  checker), and every AVX2 call is guarded (`compiler/src/vector.rs`).
- **Feasible as contracts:** the small scalar helpers (`dec_acc_merge`, the fold, the bound
  computation) get `ensures` clauses in the decidable fragment where they fit, and run-time
  checks where they do not.
- **Not feasible with the current prover:** equivalence of a vector kernel with its reference.
  That is carried by tests (5.2) and is listed as a target for a future bit-vector prover.
- **Proven by an exhaustive or closed-form test in Rust**, not by the Sond prover: the reciprocal
  construction. A compiler-side test computes, for every 10^k with k in 1..18 and for a set of
  other divisors (2..1000, 10000, the boundaries of 2^32 and 2^63), the multiplier the library
  would compute and checks the Granlund-Montgomery inequality for the full dividend range, plus
  every dividend of the form `q * d + r` with `r` in `{0, 1, d/2 - 1, d/2, d/2 + 1, d - 1}` around
  `q` in `{0, 1, 2^32, 2^63 / d}`, against `u128` division. For 32-bit dividends and a handful of
  divisors the check is exhaustive.

### 5.2 Tests

- `compiler/src/vector_tests.rs`, `compiler/src/codegen/vector_tests.rs` and
  `compiler/src/codegen/neon_tests.rs` gain the `i64x2`/`i64x4` lanes and `vany`, against the
  existing Rust lane model on the edge values, in SSE, AVX2 and NEON.
- `lib/any/decimal_bulk_test.snd`: the golden vectors and the property families of section 4.3.
  The golden vectors are the existing ones, reused as columns: the `java.math.RoundingMode`
  table and the 22-row table of `lib/any/decimal_test.snd` ("seven modes on halves, near-halves,
  thirds, zero and cent boundaries"), the -7/2 row under every mode, `max * 2 / 4` (a tie through
  the 128-bit path), and the tax cases of `lib/any/money_test.snd` (33.33 at 21 percent is 7.00;
  0.10 at 21 percent is 0.02 or 0.03 by mode). Each row becomes one element; the expected value
  is both the literal in the table and the scalar core's value.
- **Fuzz equivalence:** a long-running job (not part of the normal suite) runs the property
  families with fresh seeds and prints the seed of any mismatch.

### 5.3 Benchmark method

Following `benches/simd/run.sh`: every variant first checks its output against the reference and
prints `WRONG` on a mismatch; then interleaved rounds, the median reported. Variants: the current
per-element core in a loop (`dec_add` or `dec_muldiv_round` per value), the bulk reference, the
128-bit kernel, the AVX2 kernel, and a C baseline with `__int128` at `-O2` as the "good scalar
code" bar. Column sizes: 4 Ki values (L1), 256 Ki (L2/L3) and 16 Mi (main memory), so compute
and bandwidth are separated. Results are reported per CPU class: an x86-64 core without AVX2, an
x86-64 core with AVX2, an AArch64 core.

### 5.4 Expected speed-up (ESTIMATES, nothing measured)

Against good scalar code for the same exact algorithm, on a column that fits in L1/L2. From main
memory every kernel of the first rows is bandwidth-bound and gains little (about 1x to 1.3x).
Against the current per-element core the ratios are larger, because each call there builds a
`DecResult` and divides with the hardware divider or a 64-step loop; that part of the gain comes
from the bulk algorithm, not from lanes.

| operation | AVX2 (4 lanes) | SSE4.2 / NEON (2 lanes) | basis |
|---|---|---|---|
| exact sum, partial sums | 1.5x to 2.5x | 1.0x to 1.5x | 5 to 7 vector instructions per 4 values against 3 to 4 scalar per value |
| min, max | 2x to 4x | 1.5x to 2x | compare plus select per vector |
| compare, count above | 2x to 4x | 1.5x to 2x | compare plus subtract per vector |
| `x * k`, checked | 0.8x to 1.3x | about 1x | scalar `imulq` plus `jno` is already 2 instructions |
| `round(x * num / den)`, rescale | 1.0x to 1.4x over a scalar reciprocal loop | about 1x | about 40 instructions per 4 lanes against about 15 per value |
| the same, scalar reciprocal against the current core | several times (no estimate tighter than that is honest) | same | a multiply-high replaces a divide or 64 steps |
| dot product, fast path (both magnitudes below 2^31) | 2x to 3x | 1.2x to 1.8x | one `vpmuludq` per product plus the exact sum |
| dot product, general | about 1x | about 1x | 64x64 decomposition |
| group sums, up to 4 keys | 1.2x to 2x | about 1x | one masked accumulator per key |
| group sums, more than 8 keys | scalar | scalar | AVX2 has no scatter or conflict detection |

With AVX-512 IFMA or SVE2 the multiply rows are expected to reach 2x to 3x; this RFC does not
target those features (phase 3 decides on measured data).

## 6. Phasing

| Phase | Content | Done when | Effort (estimate) |
|---|---|---|---|
| **1** | Compiler: `i64x2`/`i64x4` and `vany` in the frontend, x86-64 (SSE and AVX2) and NEON lowering. Library: `DecAcc`, `dec_acc_*`, `dec_sum`, `dec_min`, `dec_max`, `dec_count_above`, `dec_cmp_each`, `dec_mul_int_each`, each with its reference, the overlap check, the `dec_scalar_only` switch. Benchmark. | Frontend and lane-model tests green in SSE, AVX2 and NEON; `decimal_bulk_test.snd` green with every kernel equal to its reference on every family of section 4.3; the full suite and `tree_compile_check` green. A kernel ships only if it is not slower than the reference on any measured size, and the AVX2 sum is at least 1.5x the reference on the L1 column; otherwise dispatch skips it. | 2 to 3 weeks |
| **2** | The reciprocal construction with its Rust proof test; `dec_muldiv_each`, `dec_sum_muldiv`, `dec_muldiv_each_sum`, `dec_rescale_each`, the money wrappers (tax, gross from net, net from gross per element), `dec_dot`, `dec_dot_each_rounded`, `dec_group_sum`. Scalar reciprocal kernels first, AVX2 kernels second. | The proof test passes for every 10^k and the divisor set; every function equal to its reference on golden vectors, all eight modes and the property families; the scalar reciprocal path is at least 3x the per-element core on the L1 column; an AVX2 multiply kernel ships only if it is at least 1.2x the scalar reciprocal path. | 3 to 4 weeks |
| **3** | AArch64: the 128-bit kernels already compile to NEON from phase 1 and 2 sources; this phase measures them on a real core, tunes the NEON lowering of the new operations, and decides, on data, whether to add target features for SVE2 and for AVX-512 (IFMA, DQ). Typed wrappers over `money<C>[]` and `decimal<P,S>[]` (resolved question 7). | The whole property suite green under qemu and on a real AArch64 core; a measured table per CPU class in `docs/perf-simd.md`; a written decision on each wider ISA. | 1 to 2 weeks, plus any new target feature as its own RFC section |

## 7. Resolved questions

1. **Overflow rule of a bulk sum: the exact final total.** A bulk sum fails only when the exact
   final total does not fit an i64. Each lane keeps a 128-bit accumulator, the lanes and blocks
   are merged exactly, and the result is independent of the order of the additions. It is the only
   rule lanes, blocks and `par` can keep bit-identical, it never reports an error for a total that
   fits, and the operators on `money<C>` keep their trap unchanged (section 8, item 2).
2. **Errors in element-wise functions: the whole column.** Every element is processed, `DecBulk`
   reports `first` and `failed`, and a failed position holds 0. A stop rule would make the content
   of `out` depend on block boundaries.
3. **Surface: the library.** `lib/any/decimal_bulk.snd`, with a scalar reference for every
   function (section 3.1). No intrinsics in user files (section 3.3) and no auto-vectorisation
   (section 3.2).
4. **The vector additions: the minimal set, in phase 1.** `i64x2`, `i64x4` and `vany` (section
   3.4), nothing more. Without them the kernels would still work on `u64` lanes, at 2 extra
   instructions per compare and a lane-by-lane OR for every block test.
5. **Wider ISAs: only after measurement.** No AVX-512 or SVE2 target feature until phase 2's
   measurements exist; then a decision per feature, since only the multiply kernels need them.
6. **The AVX2 multiply kernels: only at 1.2x or more.** An AVX2 multiply kernel ships only when it
   beats the scalar reciprocal path by at least 1.2x on the measured sizes. The estimate says most
   of the gain is the reciprocal, which scalar code gets too.
7. **Typed columns: `i64[]` now, typed wrappers in phase 3.** Columns are `i64[]` of units
   (RFC-0022 section 10, and the caller-kept scale of `decimal.snd`). Wrappers over `money<C>[]`
   and `decimal<P,S>[]` come in phase 3, once generics (`where T: Amount`, RFC-0029) can carry the
   bridges (`money_minor`, `decimal_units`) through a type parameter.
8. **Builds without vector registers: the switch now.** The library feature `dec_scalar_only`
   (section 4.2) exists from phase 1; RFC-0003's `kernel` profile sets it once profiles are
   enforced.
9. **Partial overlap of `out` and an input: refused at run time.** The one-function unsafe helper
   of section 3.5 returns `DEC_BAD_INPUT`. A compile-time non-aliasing rule for parameters would be
   a language change with its own RFC.
10. **Rounding once or per element: both.** Every operation that rounds over a column comes in the
    two forms: rounded once at the end (`dec_dot`, `dec_sum_muldiv`) and rounded per element
    (`dec_dot_each_rounded`, `dec_muldiv_each_sum`, and the element-wise `dec_muldiv_each`). The
    bulk layer does not decide RFC-0022 section 13, question 2 (VAT per line or per rate group);
    the caller chooses by the function it calls.
11. **The evaluator's rounding: aligned with the library.** `compiler/src/decimal.rs` rounds a
    negative tie away from zero, as `RoundHalfUp` in `lib/any/decimal.snd` does, so no tool of the
    project rounds a negative tie differently (section 8, item 1).

## 8. Contradictions found with existing RFCs and code

1. **Two meanings of "half-up" (resolved).** `compiler/src/decimal.rs::round` used to round a
   negative tie toward plus infinity (-2.345 became -2.34), while its `div` rounded the guard
   digit away from zero and `lib/any/decimal.snd`'s `RoundHalfUp` sends a tie away from zero
   (-2.345 becomes -2.35), which is COBOL's NEAREST-AWAY-FROM-ZERO in RFC-0023's table. The
   evaluator now rounds a negative tie away from zero too (resolved question 11), so the three
   agree. This RFC still takes its golden vectors from the library.
2. **Order of overflow.** RFC-0022 section 3.4 makes `+` on an amount trap at the first running
   total that does not fit; this RFC's `dec_sum` fails only when the final total does not fit.
   For `MAX, 1, -1` the loop traps and `dec_sum` returns `MAX`. Both are defined and checked, and
   both stay: the operator keeps its trap, and the bulk functions follow the exact-final-total rule
   (resolved question 1). A program chooses the rule by writing a loop or calling the library.
3. **RFC-0003 has no instruction-set level.** Its profiles restrict effects and capabilities and
   name back ends; the choice between SSE and AVX2 lives in `#[target_feature(avx2)]`,
   `--target-feature=avx2` and `cpu_has_avx2()` (`compiler/src/vector.rs`), documented only in
   `docs/perf-simd.md`. RFC-0003's `kernel` profile said nothing about vector registers in
   kernel mode, where their state is not saved for the program. Section 4 follows the code;
   RFC-0003 section 3.1 now states that the `kernel` profile sets the scalar-only switches of the
   libraries (resolved question 8).
4. **SSE4.1 or SSE4.2.** The header of `compiler/src/vector.rs` says the 128-bit types are
   "SSE4.1 on x86-64"; `docs/perf-simd.md` and `compiler/src/codegen/vector.rs` say SSE up to
   SSE4.2, and `vcmpgt` on 64-bit lanes emits `pcmpgtq`, which is SSE4.2. The kernels here need
   SSE4.2; the header comment should say so.
5. **"Which type for what" (resolved).** `docs/implemented-language-surface.md` listed `Money`
   and `Decimal` as the types to use and "scaled `i64`" as the one not to use, while the
   implemented types are `money<C>` and `decimal<P,S>`, and RFC-0022 section 10 says arrays of
   amounts are `i64[]` of minor units. That table now names `money<C>` and `decimal<P,S>` and says
   that a column of amounts is `i64[]` of minor units. The v1 bulk API takes `i64[]` of units because that is the only array of amounts
   the language has; the typed wrappers of phase 3 close that gap (resolved question 7).
6. **Running sums of `decimal<P,S>`.** RFC-0023 section 5.1 widens `a + b` to
   `decimal<max(Pa,Pb)+1, S>` and refuses past 18 digits, so a loop `acc = acc + x` on a
   `decimal<18,S>` accumulator does not compile without a `narrow` at every step. `dec_acc_*`
   gives such a sum an exact accumulator and one size check at the end; a typed form
   (`sum(xs) else size_error { .. }`) would be a language addition for RFC-0023 to decide.

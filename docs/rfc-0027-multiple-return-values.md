# RFC-0027: a function returns several values

Status: IMPLEMENTED (parser sugar: the result is a struct `__tuple_N_<key>` with fields `f0`,`f1`,...; `return a, b`, `let q, r = f()`, `q, r = f()` into places that already exist (variables, elements, fields), `_` skips; E2701 `return a, b` without declared results, E2702 a `return` with the wrong number of values, E2703 a `let` whose target count differs from the callee's results, E2704 more than 8 values (section 3); `compiler/tests/multi_return.rs`). A function may return several values instead of one, as in Go or Python.

## 1. Why

Today a function that has two results invents a struct for them or writes one through a pointer
parameter. Both are ceremony for what Go and Python write as `a, b = f()`. The return of a small
struct by value already travels in RAX:RDX (`codegen/mod.rs`, "returns a small struct/enum by
value"), so the machine side exists; what is missing is the surface and its rules.

## 2. Surface

```
fn divmod(a: i64, b: i64) -> (i64, i64) {
    return a / b, a % b
}

let q, r = divmod(17, 5)          // two new bindings
let mut q2, r2 = divmod(9, 4)     // mutable bindings
q, r = divmod(q, r)               // assignment to existing places
let _, only_r = divmod(7, 2)      // `_` discards a value
```

- The result type is a parenthesised list of 2 or more types: `-> (T1, T2, ...)`.
- `return e1, e2` returns them; the tail of the body may be `(e1, e2)` written with the same comma
  list `e1, e2`.
- A call that returns several values is only legal as the whole right-hand side of a `let` or an
  assignment with exactly as many targets, or as an expression statement (all values dropped). It
  is **not** a value: no `f(g())` spreading, no `(a, b)` literal outside a return, no tuple stored
  in a variable, a field or a channel. That keeps it a calling convention and not a new type.
- Naming the results is allowed and documents them (the single named result `-> (vat_amount: Money)` already exists for contracts; with 2 or more entries the same parentheses are the result list, so a one-entry list stays what it is today): `-> (quotient: i64, remainder: i64)`.

## 3. Errors

As implemented (`compiler/src/parser/mod.rs`, tests in `compiler/tests/multi_return.rs`):

- E2701: `return a, b` in a function whose signature does not declare several results.
- E2702: a `return` gives fewer or more values than the signature declares. It is checked on every
  `return`, so a path that returns a different count is refused with it.
- E2703: a `let a, b = f()` names a different number of targets than `f` declares results; the
  message names both counts. Checked once the whole program is read, so a callee declared after
  its caller is checked too.
- E2704: a signature that declares more than 8 values (the ABI limit below); the message names the
  count. Checked where the result list `-> (T1, ..., Tn)` is read.

Not yet:

- A multi-value call used as a single value (`let x = divmod(..)`, `divmod(..) + 1`).

The first draft of this section numbered the checks differently (E2701 the target count, E2702 a
multi-value call used as a single value, E2703 a path with a different count); the implementation
gave E2701 and E2702 the meanings above, and E2703 the `let` target count, the check closest to the
first draft's wording. This assignment of E2703 is provisional.

## 4. Calling convention (the part that must not surprise)

- 1 value: as today.
- 2 values of word class: RAX, RDX (x86-64) and X0, X1 (aarch64), the same registers the small
  struct return uses.
- 3 to 8 values, or any `f64`: the caller reserves a block in its frame and passes its address in a
  hidden first argument; the callee writes the values there. This is what a struct of 3 or more
  words already does ("the callee wrote into r's own region through the buffer argument").
- Views and slices are values of 1 and 2 words and count as such; a slice result takes 2 slots.
- No heap allocation, ever. The block lives in the caller's frame, so the escape rule is the usual
  one: a result that is a view into the callee's frame is the existing "returns the stack view"
  error.

## 5. Interactions

- **Contracts**: `ensures` may name results by position, `result.0`, `result.1`, or by their names
  when declared.
- **Bounds prover and refinements**: each target is an ordinary `let`, so `let q, r = divmod(a, b)
  where r < b` is a refinement on one target. A callee's `ensures` about a result flows to the
  matching target.
- **Errors as a second value**: `fn read_all(fd) -> (u8[], i64)` with the second value an error
  code works with no extra feature; whether to add a dedicated error value is a separate RFC.
- **Money (RFC-0022)** and **fd**: results keep their types; no conversion on the way out.
- **Races (RFC-0010)**: a `spawn` of a multi-value function discards the results unless it is
  joined through `par let`, where each target binds one result: `par let q, r = divmod(..)`.
- **Lambdas**: a lambda may return several values; its lifted `lmbd_anon_<n>` function follows the
  same convention.

## 6. Implementation order (TDD, each step with its test first)

1. Parser: result list in the signature, `return a, b`, `let a, b = call`, `a, b = call`.
2. AST: `Function.ret` stays `Option<Type>` for 0 or 1 result; add `rets: Vec<Type>` for 2 or more
   (one source of truth, `ret` is the first for old consumers).
3. Pointer pass and type checks: arity (E2701..E2704), kinds per position.
4. Lowering: a multi-value call becomes a call that fills the result block, then one `let` per
   target reading its slot; the callee's `return a, b` becomes stores into the block then `return`.
5. Back ends: x86-64 then aarch64 for the 2-value register case and the block case; PIC16 keeps
   its single-value rule and refuses multi-value results by name.
6. Standard library: migrate the "result through a pointer parameter" functions (`out: *T`) and the
   single-use result structs to multi-value returns.
7. Docs: RFC-0001 grammar, `implemented-language-surface.md`, Sond.md (under 12000 bytes).

## 7. Open questions

- `_` as a discard: reserve it as a name.
- Whether `return` of the tail needs parentheses to avoid ambiguity with a comma expression (there
  is no comma operator in Sond, so no).
- Result names as keyword access (`r = divmod(..); r.quotient`): rejected here, because it would
  make the result a value, which section 2 avoids.

# RFC-0030: lambdas, lifted to named functions at compile time

Status: IMPLEMENTED core (`compiler/src/lambda.rs`: `fn(x) => e` and `fn(x) { .. }`, lifting to `lmbd_anon_<n>`, capture by value, function types by specialization; E3001..E3004; `compiler/tests/lambdas.rs`). E3005 done (a lambda that names itself). Direct call `(fn..)(args)` and lambdas in provider methods done. Callbacks in every form, function values returned, stored in struct fields and arrays (section 10; E3006, E3007; `compiler/tests/callbacks.rs`). Module-level function values and the compile-time proof that a slot holds a function before it is called (sections 10.3 and 10.5; E3008). Lambdas spare extracting code into named functions needlessly: the compiler lifts each lambda into a function `lmbd_anon_<n>`, and internal functions not reused elsewhere move into lambdas (section 6).

## 1. Syntax (already in RFC-0001 section 4.15)

```
let double = fn(x: i64) => x * 2
let log = fn(msg: u8[]) { write(2, msg) }          // block body, no result
sort(items, fn(a: i64, b: i64) -> bool => a < b)
spawn fn() { serve(conn) }()                        // a lambda called at once
```

Parameter types are written when inference cannot give them (section 4). The body is an
expression after `=>`, or a block in braces.

## 2. Meaning: lifting, no closure at run time

The compiler replaces each lambda with a call to a new function declared at the top level of the
program:

```
fn lmbd_anon_<n>(<captured values...>, <parameters...>) -> R { body }
```

`<n>` is a global counter over the whole compilation, in source order (files in include order), so
the names are deterministic and the same program always lifts to the same names. There is no
closure object, no environment record, no heap: what a lambda mentions from its surroundings is
passed as extra leading arguments at every place the lambda is called.

## 3. What a lambda may capture

Capturing is by value, decided at the point where the lambda is written:

- a number, `bool`, `fd`, `money<..>`, a view, a slice or a `*T` is copied (one word, or the
  fat-pointer words) into the lifted function's extra parameters;
- a value struct is copied if it is 3 words or fewer, otherwise captured as a read-only `*T`;
- a captured name that is `mut` and assigned after the lambda is created is an error (E3001): the
  lambda sees the value it had when it was written, and a later change would silently not reach
  it. `let` bindings are the normal case.
- the lambda cannot assign to a captured name (E3002); it may mutate through a captured `*T` or
  view, subject to the race rules of RFC-0010.

This is the same rule a `fork(...)` body already follows (it lists what it uses and the child
inherits only that), extended to be implicit and compile-time.

## 4. Function types

A lambda needs somewhere to go. The surface adds one type form:

```
fn(i64, i64) -> bool           // a function from two integers to a bool
```

- It is a **compile-time** type: a parameter or `let` of function type must be bound, at the call
  site, to a lambda or the name of a named function, and the callee is **specialized** for it
  (as generics are, RFC-0029): `sort(items, fn(a, b) => a < b)` produces `sort__lmbd_anon_7`, whose
  inner call to the comparison is a direct call. There is no function pointer and no indirect call
  at run time. Nothing inlines that call today: the compiler has no inliner, so the call stays a
  call.
- Consequences: passing it down further to another function is fine (that callee is specialized
  too). Storing it in a struct field or an array, or returning it, makes it a FUNCTION VALUE
  (section 10). A module-level binding may hold one that captures nothing (section 10.5); a
  channel still cannot (E3003).
- Inference: a parameter's type comes from the function-type parameter it is passed for, so
  `sort(items, fn(a, b) => a < b)` needs no annotations; a lambda assigned to a `let` with no
  target type must annotate its parameters.
- Recursion: a lambda cannot refer to itself (it has no name); a recursive helper is a named
  function. Specialization depth is bounded as in RFC-0029 (E2905).

## 5. Interactions

- **Escape analysis / pointers (RFC-0026)**: captured views and pointers keep their labels, so a
  lambda that captures a stack view cannot be passed to `spawn` (the existing "gives a thread"
  error). Captured values follow "a pointer must be justified" exactly as parameters do.
- **Bounds prover**: the lifted function is an ordinary function; facts known about captured
  values are carried to the call site as `requires`, so the prover sees them.
- **Generics (RFC-0029)**: a lambda in a generic function is lifted per instantiation.
- **Races (RFC-0010)**: `spawn` / `par` accept a lambda; its captured values are what the child
  inherits, as in `fork`.
- **Multiple results (RFC-0027)**: a lambda may return several values.
- **Contracts**: `requires`/`ensures` of the function-typed parameter apply to the lambda body.
- **Debugger / symbols (RFC-0016)**: the lifted function carries the source line of the lambda and
  the name `lmbd_anon_<n>` plus a `from <enclosing function>:<line>` note.

## 6. The migration of internal functions to lambdas (goal extension)

Once lambdas work, a function is migrated to a lambda when ALL of these hold, found by a script
over the whole tree (not by hand):

1. it is not `pub`, not a test, not `unsafe`-only machinery referenced by name elsewhere;
2. it has exactly one call site in the program (the call graph says so, includes counted);
3. its body is short enough to read in place (the limit: 12 lines, set from the existing code);
4. it captures nothing that is `mut` and reassigned after the call site (E3001 would refuse it).

A function with 2 or more call sites, or a `pub` one, stays named: "reused outside" is the
test. The script lists candidates first, the design rule (not reused outside) decides, and each
batch lands with the lib suite unchanged.

## 7. Errors

- E3001 a captured `mut` name assigned after the lambda.
- E3002 a lambda assigns to a captured name.
- E3003 a function-typed value stored, returned or sent.
- E3004 the lambda's parameter types cannot be inferred (names them).
- E3005 a lambda that calls itself.
- E3006 a function or lambda of another signature where a function type is expected (the message
  shows both signatures), a function value used as anything but a function, a call of something
  that is not a function, or a call of a function value of a signature no function is ever made
  a value of.
- E3007 a lambda that escapes (returned, stored in a field or an array, assigned to a `let mut`)
  and captures a name.
- E3008 a slot that holds a function (a local, a struct field, an array element, a module-level
  binding) that may be called or handed on before it is given a function; the message names the
  slot and says how to give it one.

## 8. Implementation order (TDD)

1. Parser: `fn(params) => expr` and `fn(params) { block }` as an expression; `fn(T, U) -> R` as a
   type. AST: `Expr::Lambda { params, ret, body }`, `Type::Fn(Vec<Type>, Box<Type>)`.
2. Capture analysis (the same walk `fork.rs` uses to check its capture list).
3. Lifting pass (new `lambda.rs`), before the checks that need every function to exist, producing
   `lmbd_anon_<n>` with the global counter; calls to a bound lambda become direct calls.
4. Specialization of functions that take function-typed parameters.
5. Errors and tests; aarch64 needs nothing new (they are plain functions).
6. Migration script and batches (section 6).
7. Docs: RFC-0001 grammar section, `implemented-language-surface.md`, Sond.md.

## 9. Open

- Whether a lambda may capture by reference a `mut` local (rejected here, E3001).
- Whether function types may ever be stored: yes (section 10).
- Where the captured values of a lambda that escapes would live (section 10.4): nowhere; a
  capturing lambda that escapes stays refused (E3007).

## Note: relation to RFC-0001

RFC-0001 section 4.15 writes a lambda `fn(x) => expr` with untyped parameters. This RFC's forms are
the ones implemented and the ones to read: typed parameters, `fn(a: i64) -> bool { .. }` with a
block body and no `=>`, and the expression body with `=>`. A parameter may be left untyped only
where a function-type parameter gives its type (section 4: `apply(fn(x) => x + 1, 41)`, test in
`compiler/tests/lambdas.rs`); a `let` of a lambda with an untyped parameter is E3004
(`a_parameter_type_that_cannot_be_inferred_is_refused`). RFC-0001 section 4.15 is updated to match
(done: `<lambda_param> ::= <ident> (":" <type>)?`).

## 10. Callbacks and function values

A callback can be handed to a function in every form below. The forms, all
tested end to end in `compiler/tests/callbacks.rs` (x86-64, and AArch64 under qemu):

```
fn apply(xs: i32[], f: fn(i32) -> i32) -> i32 {
    let mut s: i32 = 0
    for x in xs {
        s = s + f(x)
    }
    s
}
fn double(x: i32) -> i32 { x * 2 }
fn inc(x: i32) -> i32 { x + 1 }
fn pick(twice: bool) -> fn(i32) -> i32 {      // (4) a function returned by a function
    if twice {
        return double
    }
    return inc
}
fn tripler() -> fn(i32) -> i32 {              // (5) a lambda returned by a function
    return fn(x: i32) -> i32 => x * 3
}
struct Op { f: fn(i32) -> i32, k: i32 }
type Unary = fn(i32) -> i32

fn main() -> i64 {
    let a: i32[3] = {1, 2, 3}
    let k: i32 = 10
    apply(a[0:3], fn(x: i32) -> i32 { x * 2 })   // (1) a lambda written in the argument
    apply(a[0:3], fn(x: i32) -> i32 => x + k)    //     ... that reads the caller's `k`
    let f = fn(x: i32) -> i32 => x * k           // (2) a lambda bound to a local
    apply(a[0:3], f)
    apply(a[0:3], double)                        // (3) a named function
    let g = pick(true)                           // (4)
    apply(a[0:3], g) + g(20)
    let o = Op { f: double, k: 4 }               // in a struct field
    o.f(o.k)
    o.f = inc
    let ops: Unary[2] = {double, inc}            // in an array
    ops[1](5)
    0
}
```

### 10.1 Two representations, chosen where the callback is used

- **Known where it is passed** (forms 1, 2, 3, and a parameter of function type passed on again):
  section 4 unchanged. The callee is specialized, the call is direct, and the lambda may capture
  by value from the frame it is written in, because it never leaves the call.
- **Known only at run time** (form 4 and 5, a struct field, an array element, a `let mut` of
  function type, or anything computed from them): a FUNCTION VALUE. It is defunctionalized: the
  value is a `u32` tag, `0` meaning "no function" and `1..` the functions of that exact signature
  that the program ever makes a value of. Calling it calls `__fncall_<n>(tag, args..)`, generated
  once per signature, which compares the tag and calls each candidate DIRECTLY. The whole program is
  known at this point, so the set is closed. There is still no code pointer and no indirect jump; a
  callee whose argument is a value is specialized once for "a value" (`apply__dyn`).

The tag is internal: a function value cannot be used as a number, compared, or built from one
(E3006); it is called, passed where the same function type is expected, returned or stored.

### 10.2 Types

Two function types are the same when their parameter and result types are the same, in order
(`fn(i32) -> i32` written twice, or through a `type` alias, is one type). A lambda's unwritten
parameter types come from the function type it is passed for. Anything else where a function type
is expected is E3006, and the message shows both signatures:
`argument 2 of `apply` (the parameter `f`) is a `fn(i32) -> i32`, and `add` is a `fn(i32, i32) -> i32``.

### 10.3 What the analyses see

Every call is a direct call to an ordinary function, so the passes need nothing new:

- **free / ptrcheck / linear kinds**: a pointer passed to a callback that frees it is handed on
  (no leak for the caller); one passed to a callback that only reads it stays the caller's to free.
  Through a function value the dispatcher calls every candidate, so a pointer is handed on if ANY
  candidate keeps it: conservative (a false refusal is possible, a missed leak is not).
- **races**: `spawn call(fn(t: i64[]) -> i64 { .. }, s)` is a spawn of the specialization, and its
  writes are seen through the callee as for any spawn.
- **effects (RFC-0011)**: a callback's effects are its caller's. Through a function value the
  effects are the union of every candidate of the signature: conservative, by construction.
- **Unset slot (E3008)**: the compiler proves that every slot that holds a function has been
  given one before anything reads it. A `let` that leaves slots without a function (`let ops:
  Unary[2]`, `let o: Op` for a struct with a function field, `let h: Unary`, a struct literal that
  leaves a function field out) must be followed, in the same block, by statements that give each
  slot a function (`ops[0] = double`, `o.f = inc`, `h = inc`) before the slot is called, read, or
  `x` is handed on whole. An assignment inside an `if`, a `match` or a loop does not count, since
  it may not run; neither does an index that is not a literal. A struct literal that leaves a
  function field out anywhere but as the whole value of a `let` or an assignment is refused, as
  nothing could give the field a function. The message names the slot and the fix:
  `function `main`: `ops[1]` holds a function and may be called before it is given one: assign
  it (`ops[1] = some_function`) before `ops` is used, or give the functions where `ops` is
  declared (`= {f, g}`) [E3008]`. Tag 0 stays as a backstop the analysis makes unreachable:
  calling it stops the program (`ud2` on x86-64, `brk` on AArch64).

### 10.4 Captures of a lambda that escapes: refused

A lambda that becomes a value LEAVES the place it is written (returned, stored), so its captured
values would need somewhere to live beyond that frame. Sond has no hidden heap, so it is refused
(E3007, `the lambda escapes (it becomes the result of `adder`) and captures `k``). A non-capturing
lambda escapes freely (form 5). The state goes in an explicit parameter or a struct next to the
function value. Options weighed and not taken: captures inside the value by copy, an environment
in a named arena the caller gives, a typed context.

### 10.5 Module-level function values

A module-level binding may hold a function value, or a table of them, when what it holds captures
nothing: the name of a function or a lambda (at module level there is nothing to capture).

```
type Unary = fn(i32) -> i32
let TWICE: Unary = double
let THRICE: Unary = fn(x: i32) -> i32 => x * 3
let OPS: Unary[2] = {double, inc}
let mut CUR: Unary = double

fn main() -> i64 {
    CUR = inc
    let r = TWICE(5) + THRICE(5) + OPS[1](10) + CUR(5)
    r as i64
}
```

It is stored as its tag in `.data`, so no code runs before `main`. Its value must be given where it
is declared (E3008 otherwise, naming the binding), and must be a name or a lambda: anything
computed, such as a call, is E3003. A `let mut` one may be given another function of the same
signature. A table is written as a constant table of words (the form every backend already
writes), so it is indexed (`OPS[i](x)`, `OPS[i] = f`) and never handed on whole (E3003): copy the
functions needed into a local table to pass them on.


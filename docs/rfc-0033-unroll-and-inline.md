# RFC-0033: Inlining and loop unrolling

| Field       | Value |
|-------------|-------|
| RFC         | 0033 |
| Status      | **ACCEPTED (design). Not implemented.** The questions of section 11 are resolved. |
| Date        | 2026-12-23 |
| Motivation  | The compiler should unroll loops where it pays, and inline functions. Today every call is a `call` and every loop runs as written. |
| Related     | RFC-0001 (grammar, attributes), RFC-0003 (target profiles), RFC-0010 (concurrency), RFC-0012 (checked arithmetic), RFC-0016 (step debugger), RFC-0020 (self-hosting), RFC-0025 (unsafe files), RFC-0026 (pointers), RFC-0029 (generics), RFC-0030 (lambdas), `docs/perf-intrinsics-and-register-allocation.md`, `docs/perf-regalloc2.md`, `docs/perf-simd.md` |

## 1. What exists today

Everything in this section was read in the code; nothing below assumes a pass that is not there.

- **No inliner and no unroller.** No pass in `compiler/src/` copies a callee's body into a caller or
  replicates a loop body. A call is emitted as `call`, a loop as its condition, body and back edge.
- **No intermediate representation.** The x86-64 backend (`codegen/mod.rs`) lowers the AST straight
  to AT&T text with an accumulator scheme; `codegen/regalloc.rs` then allocates registers over that
  text (Chaitin-Briggs, 12 allocatable registers, use counts weighted 10x per loop level), and a
  liveness-checked peephole cleans up (`docs/perf-regalloc2.md`). The AArch64 backend
  (`codegen/aarch64.rs`) is a stack machine with no allocator. PIC16 (`codegen/pic16.rs`) is a
  separate emitter with one byte per local.
- **No loop vectoriser.** `compiler/src/vector.rs` and `codegen/vector.rs` implement explicit SIMD
  value types (`u32x4`, `u32x8`, ...) that the programmer writes; `codegen/vecalloc.rs` colours them
  on 16 vector registers. Nothing turns a scalar loop into vector code.
- **Constant folding exists in narrow places.** `codegen::const_eval_i64_env` folds integer
  expressions with wrapping `i64` arithmetic for global initializers and the target markers
  (`__target_aarch64__`); `check.rs` `const_fold` rejects constant expressions that overflow
  (RFC-0012 on-ramp); `verify.rs` `fold_const_int` seeds immutable scalar globals into the prover.
  Expression code reads an immutable global from memory (`movq NAME(%rip)`).
- **The backend already rewards constants.** A literal right operand is an immediate, a constant
  shift or rotate count is an immediate, `a[k]` with a constant `k` is a displacement
  (`docs/perf-intrinsics-and-register-allocation.md`, "What the backend now emits"). Inlining a call
  with literal arguments, or fully unrolling a loop with a constant counter, feeds exactly these.
- **Specialisation happens in the parser.** At the end of `Parser::parse_program`
  (`parser/mod.rs`), `lambda::lift` turns every lambda into a top-level `lmbd_anon_<n>` and
  specialises each function that takes a function-typed parameter per lambda it receives
  (RFC-0030 section 4: `sort__lmbd_anon_7`), and `generics::instantiate` monomorphises generics
  (RFC-0029, `name__T1_T2`, depth bounded by `MAX_DEPTH = 64`). No later pass sees a lambda, a
  function type or a type parameter. The resulting inner call is a direct call; nothing inlines it
  yet (RFC-0030 section 4 now says so).
- **Pass order** (`main.rs`, `lib.rs` `lower_program`): parse (with lifting and monomorphisation),
  ports, method extension, `lower_program` (rewrites of forks, watchers, quantifiers and `old`;
  all checks; first and second desugar), `verify_with_globals` (the prover),
  `desugar::desugar_contracts`, `desugar::disambiguate_shadows`, then codegen.
- **Range loops are a known shape.** `for i in a..b { body }` is parsed (`parser/mod.rs`) into
  `let mut i = a`, an optional `let __endN = b` when the bound is not stable (`end_is_stable`), and
  `Stmt::For { cond: i < end, is_range_for: true, .. }` whose body ends with `i = i + 1`, also
  placed before every `continue` (`step_before_continues`). The three-part form and the foreach
  form produce the same shape with `is_range_for: false`.
- **Index checks are static.** Every `a[i]` on a view or slice is proven at compile time
  (`check.rs`, RFC-0012 step 3); the generated code has no run-time bounds check to hoist or to
  eliminate. The only run-time traps are the contract guards (`emit_contract_guard`, `ud2` on
  x86-64, `brk` on AArch64), compiled in every build today (`check_contracts` is set by every
  emitter), and the money intrinsics (`__money_add` and friends, `codegen/intrinsics.rs`, `jno`).
  Plain integer `+ - *` wraps at run time.
- **Contracts are proven before codegen.** `verify.rs` proves straight-line bodies, loops with an
  `invariant`, and calls (the caller proves the callee's `requires`, the callee's `ensures` flows
  back). `old(e)` is lowered by `old_values::lower` to a snapshot local `__old_N` bound as the
  first statement of the body.
- **Coverage is per basic block, per function.** `Codegen::cov_mark` emits one mark per block entry;
  `cov_fns` groups the points by the emitted function; the scope maps a lifted lambda to the
  function it was written in (`lambda::written_in`) and an instance of a generic to its generic.
- **The debugger reads frames.** A `--debug` build calls `__dbg_step(line, %rbp)` before every
  statement; `debug_symtab::build_symtab_globals` maps a line span to a function and that
  function's `frame_layout` offsets; `__dbg_backtrace` (`debug_agent.rs`) walks the saved-`%rbp`
  chain. Register promotion is already off in `--debug` builds. No DWARF and no CFI are emitted.
- **Builds are deterministic.** Functions are emitted in source order whatever `-j` is
  (`codegen::emit_functions_isolated`, test `compiler/tests/compile_jobs.rs`); the corpus
  differential `ci/sondc-diff.sh` found the compiler deterministic on the whole tree (RFC-0020
  section 7.2). The build cache key is the resolved source, the target tag, the features, the
  `unsafe` marks, the dependency pins and a fingerprint of the compiler (`main.rs`,
  `build_cache_path`). Obfuscated builds draw a random string key per build and skip the cache.

## 2. Goals and non-goals

Goals:

1. Measurable speed-ups on real Sond code (the crypto library, parsers, the compiler itself once
   self-hosted) without changing what any program computes, prints or traps on.
2. No surprising code-size growth: every growth is bounded by a fixed cap per function and per
   program, and reported.
3. Deterministic, reproducible output: the same source, flags and compiler give the same bytes on
   every machine, for every `-j`.
4. No effect on verification soundness: the prover and every check see the program as written.
5. Stack traces, the step debugger and the coverage gate keep meaning what they mean today.

Non-goals:

- A general optimiser (common subexpression elimination, loop-invariant code motion, a new IR).
- Automatic vectorisation of scalar loops. Vector code stays explicit (`docs/perf-simd.md`).
- Any optimisation that removes, duplicates or reorders a memory access the source performs.
  Loads and stores through `*p` are plain, not volatile (RFC-0026 section 7, open questions),
  and memory-mapped device code relies on the order written.
- Changing the contract-guard policy (whether a proven proposition still gets a run-time guard).

## 3. Where the passes run

```
parse (lambda lifting, monomorphisation)
  -> lower_program (checks, desugar)
  -> verify
  -> desugar_contracts, disambiguate_shadows
  -> NEW: opt::inline  ->  opt::unroll  ->  opt::fold
  -> codegen (x86-64 / AArch64), regalloc, peephole, vecalloc
```

The new passes are AST-to-AST, in a new module `compiler/src/opt/` (`inline.rs`, `unroll.rs`,
`fold.rs`, `table.rs`), called from the driver after `disambiguate_shadows`.

Why there:

- **After verification.** The prover, every check and every diagnostic see the source program, so
  an optimisation cannot make an unsound proof sound or move an error message. The obligation the
  optimiser carries is semantic equivalence, tested (section 9), not re-proved.
- **After specialisation and monomorphisation.** Callbacks are already concrete functions
  (RFC-0030), generics are concrete instances (RFC-0029): the inliner needs no special case for
  either.
- **After `disambiguate_shadows`.** Every binding has a unique name, so the renaming the inliner
  does is a plain fresh-name substitution.
- **Before codegen.** Both backends gain with no backend change, and the self-hosted compiler
  (RFC-0020) ports one AST pass rather than one per backend.

The trade-off of an AST pass: Sond has no `goto` and no labelled `break`, so an early `return`
inside an inlined callee, or a `continue` inside an unrolled copy, has no AST spelling. Those
cases are refused (sections 4.3 and 5.4); resolved question 5 says when a backend-level node
would lift that restriction.

The optimiser is selected with `--opt=N` (resolved question 2); the level joins the cache key, as
the `host-debug` tag does today. It is opt-in, with `--opt=1`, until phase 3 passes its acceptance
criteria, and on by default from then on; `--opt=0` is always available and turns it off
(resolved question 1). It is off in `--debug` and `--coverage` builds whatever the flag says, and
for the PIC16 target (section 7).

## 4. Inlining

### 4.1 What is inlined

The unit is a **call site**, a call in one of these statement-root positions:

- `f(args)` as a statement;
- `let x = f(args)` and `let x: T = f(args)`;
- `x = f(args)`;
- `return f(args)` and a block tail `f(args)`.

A call nested inside a larger expression (`g(f(a)) + 1`) is not a site in phase 1: hoisting it
changes evaluation order unless every operand before it is pure. The second desugar already binds
struct-returning calls to temporaries in many positions, which turns some nested calls into
statement roots for free.

Candidates, in the order the cost model prefers them:

1. **Single-call-site functions.** A function called from exactly one place in the whole program,
   not exported, not address-taken (`addr_of(f)`, `codegen/builtins.rs`), not the entry. This is
   the case RFC-0030 section 6 already names (internal functions with exactly one call site), and
   it includes every lambda used once: after lifting, `lmbd_anon_<n>` has one call site in its
   specialised caller.
2. **Tiny leaf functions.** Bodies at or under the tiny threshold (section 4.4), with no calls of
   their own: getters, `cc_rotl`-style helpers, wrappers that forward to one builtin.
3. **Wrappers.** A body that is one call with its own parameters rearranged: inlining it makes the
   caller call the inner function directly.
4. **Small functions at hot sites.** Under the general threshold, scaled by the loop depth of the
   site (section 4.4).

Constants travel with the call: an argument that is a literal, or an immutable scalar global, is
substituted into the inlined body (section 4.5), so `cc_qr(ws, 0, 4, 8, 12)` in
`lib/any/crypto/cipher/chacha20.snd` becomes eight constant-index accesses after `0 & 15` folds,
and its `cc_rotl(vd ^ va, 16)` becomes a shift by an immediate.

Immutable scalar globals (`let POLY = 0xEDB88320`) are propagated into every use by `opt::fold`
with the value `const_eval_i64_env` already computes. The global itself stays emitted.

### 4.2 Order

Bottom-up over the call graph: the strongly connected components (Tarjan) in reverse topological
order, ties broken by the function's position in the resolved source, then by name. Within a
caller, sites in source order. A callee is inlined in its already-optimised form, so a chain of
small wrappers collapses in one pass. No fixed-point iteration: one pass, so the work is linear in
the program plus the growth the caps allow.

After inlining, a function that is not exported, not address-taken, not the entry, and has no call
left, is not emitted. Exported `pub fn` of a `--shared` or `--object` build keep their out-of-line
definition and name (the hard invariant of the obfuscation section of
`docs/implemented-language-surface.md` applies equally here).

### 4.3 Never inlined

A callee is refused at every site when it:

- is in a recursive SCC (direct or mutual recursion);
- is address-taken with `addr_of` (it may still be inlined at its direct sites once phase 3 lands;
  the out-of-line copy is kept);
- is `extern` (no body), or is an `interrupt fn`;
- belongs to a namespace whose frame is read by name: the debug agent (`__dbg_*`), the
  fork-generated functions (`__fork_*`), the test harness and the testing library
  (`codegen::never_instrumented`);
- contains `spawn`, `par`, a `par` binding or a `graph` binding: RFC-0010 joins every spawned thread
  at the end of the spawning function (`emit_join` in the epilogue), so inlining would move the
  join to the caller's end. Such functions also turn register promotion off (`fn_spawned`);
- contains inline `asm`, `swtch`, or anything that takes the frame pointer: the allocator turns
  promotion off for the whole function on the `# sond:asm` marker, so inlining would de-optimise
  the caller;
- has a `return` anywhere but as its last statement (no AST spelling, section 3);
- returns a struct, a slice, an enum with payload or several values (RFC-0027) in phases 1 and 2:
  these returns go through RAX:RDX or a hidden buffer, the area where the slice-return bugs of
  RFC-0020 section 8 lived. Phase 3 lifts this with its own tests;
- has `target_features` different from the caller's: an AVX2 function is VEX-encoded and runs
  `vzeroupper` before its calls (`docs/perf-simd.md`), and the caller's guard `if cpu_has_avx2()`
  is what makes running it legal;
- is a `spawn` or `par` target at that site (the call is the thread entry). The same function may be
  inlined at its ordinary direct calls.

Not refused, and why:

- **Callees in `unsafe` files (RFC-0025).** The rule is about what a file may write, checked on the
  source before this pass (`ptrcheck.rs`). Machine code has no file boundary; the declaration does
  not reach codegen. The `--explain=frontier` report still lists the function.
- **`wrapping fn`.** The modifier changes compile-time checks only, which have run. An inlined
  wrapping body keeps its operators; section 5.3 is the one place where the caller's and callee's
  modifiers matter.
- **Callees with contracts.** See section 4.6.
- **Callees with `arena` or `lock` blocks.** Both are lexical and are released at their closing
  brace on every exit, which the inlined copy keeps. The arena escape check has already run.

### 4.4 Cost model

Size is counted in **AST nodes** (every `Expr` and `Stmt` node is 1, a call 5 for the argument
moves and the clobbers it implies). AST nodes are deterministic, cheap to count, identical in the
Rust and the Sond compilers, and independent of the backend. They are a proxy for instructions:
phase 3 measures the ratio per target on the corpus and records it in the table.

Thresholds live in one table, `opt/table.rs`, keyed by target, with no environment variable, no
host detection and no wall-clock budget. Starting values (ESTIMATED, to be calibrated in phase 3,
then frozen):

| | x86-64 | AArch64 | PIC16 |
|---|---:|---:|---:|
| tiny leaf, always inlined | 12 | 12 | off |
| single call site | 400 | 400 | off |
| general, loop depth 0 / 1 / 2+ | 30 / 60 / 90 | 30 / 60 / 90 | off |
| a literal argument that reaches a shift count, an index or a divisor | -4 each | -4 each | |
| caller after inlining, hard cap | 4000 | 4000 | |
| caller growth, hard cap | 2x + 200 | 2x + 200 | |
| caller frame growth, hard cap | 4 KiB | 4 KiB | |
| whole program growth, hard cap | 1.25x | 1.25x | |

Loop depth is the same notion the allocator uses to weight uses (back edges of the AST loops
around the site). AArch64 keeps the x86-64 values: without an allocator its gain from inlining is
the removed call, frame setup and push/pop traffic, which is proportionally larger, not smaller.

A site that would break a cap is skipped and reported; the caps never make a build fail. The frame
cap also keeps the caller under `spill.rs` `FRAME_LIMIT` (64 KiB): the spill pass runs before this
one, so the inliner must not push a frame past it.

### 4.5 The rewrite

For a site `let x = f(a1, .., an)` with `fn f(p1: T1, .., pn: Tn) -> R { body }`:

1. Each argument is evaluated once, in order, into `let __inlK_pI: TI = aI` (K is a counter over
   the whole compilation in pass order, as `lmbd_anon_<n>` is). The parameter's declared type is
   kept on the binding: substituting a literal `3` for a `u8` parameter would make `p << 7` an
   `i64` shift and change the result.
2. Substitution instead of a binding, only when it is exact: the argument is an `i64` literal for an
   `i64` parameter, or a variable of the same type (a caller's local cannot be changed by the
   callee's body: scalars are not addressable, and the body names only its own renamed locals).
3. Every local of the callee is renamed `__inlK_<name>`, including names that appear inside types
   (a view `u32[n]` whose length names a parameter).
4. The body's statements follow, with their own `stmt_lines` (the callee's lines); the tail, or the
   final `return e`, becomes `let x: R = e`.
5. Arrays and views the callee declares become locals of the caller and grow its frame; a view
   declared inside a loop is still reserved and zeroed at its `let` on every iteration, exactly as
   per call today.

### 4.6 Contracts

The prover ran on the source: the caller proved the callee's `requires` at this site and assumed
its `ensures`. Inlining does not change what was proven. The run-time guards are kept, unchanged in
meaning:

- the `requires` guard runs after the parameter bindings, before the body;
- `old(e)` needs nothing: `old_values::lower` already made it the snapshot `let __old_N = e` at the
  top of the body, which is copied and renamed with it;
- the `ensures` guard runs after the result is bound, with the named result (`-> (q: i64)`) bound
  to it.

This needs a guard statement in the AST that both backends lower as `emit_contract_guard` does.
Phase 1 does not add it, so phase 1 refuses callees with contracts; phase 3 adds the statement and
inlines them. Lemmas (`lemma` declarations are functions with an `ensures` and no result) follow the
same rule; whether a call to a proven lemma may be dropped is a contract-guard policy question and
out of scope.

### 4.7 Registers and frames

On x86-64 the inlined parameters become ordinary locals, which the allocator promotes like any
other. The expected effects: no argument shuffling through `%rdi..%r9`, no caller-saved values
saved around the call, no callee prologue. The cost: more simultaneously live values in the
caller; under pressure the allocator spills the coldest (Chaitin-Briggs, `weight / (degree + 1)`),
which is why the general threshold is small and the single-site threshold is bounded by the caller
cap. Vector values inlined into a vector-heavy kernel raise pressure on the 16 vector registers;
`vecalloc` already recolours on 14 with a scratch pair when anything spills.

### 4.8 Debug information and stack traces

- `--debug` builds do not inline (section 7): the step debugger, its line-to-function table and the
  saved-`%rbp` backtrace stay exact.
- Plain builds lose the inlined frames from a frame-pointer walk. Phase 4 adds an **inlined-frame
  table**: for every inlined site, a record (caller symbol, start and end label, callee name, call
  line) in a section `.sond_inline`, so a tool that walks frames can expand an address inside an
  inlined range into the callee frame and the call line. `--strip`, `--rename-internal` and
  `--obfuscate` drop the section, as they drop the symbol table.
- `#[noinline]` keeps a function as its own frame when a trace must show it.

## 5. Unrolling

### 5.1 Which loops

A loop is a candidate when it is **counted**:

- its condition is `i < E` (phase 2 and 3: `is_range_for` loops only; phase 3: the three-part and
  `i = 0; for i < N { ..; i = i + 1 }` shapes, recognised structurally);
- `i` is assigned only by the trailing step `i = i + 1` and its copies before `continue`;
- `E` is stable: a literal, an immutable binding, or a local not assigned in the body (the parser's
  `end_is_stable` already guarantees this for range loops, by binding `__endN`);
- the body has no `break`, `continue` or `return`, no `spawn`/`par`, no `lock`, no `arena`, no `asm`,
  and no `invariant` clause that names `i` in a way the copies would have to restate (the invariant
  has been proven; the clause itself emits no code).

Calls inside the body are allowed; they count at their call cost, and an inlined call counts at its
inlined size, because unrolling runs after inlining. Side effects are allowed: unrolling replays
the iterations in their order, so every effect happens the same number of times, in the same order.

### 5.2 Full unroll

When the trip count is a compile-time constant `n = b - a` (both bounds fold), `0 < n <= 16`, and
`n * body` is under the full-unroll cap (x86-64 and AArch64: 256 nodes, ESTIMATED): the loop is
replaced by `n` copies of the body with `i` replaced by the literal `a + j` in copy `j`. If `i` is
read after the loop, one `i = b` follows. `cc_ld32` in `chacha20.snd` (`for i in 0..4`) becomes four
loads with constant shifts and no branch.

### 5.3 Partial unroll with a remainder loop

For other counted loops, by a factor `k` from the table (x86-64: 4 for a body of at most 16 nodes,
2 up to 48, none above; AArch64: 2 up to 16, none above, until it has an allocator; ESTIMATED):

```
let __tripK: u64 = if b > a { (b - a) as u64 } else { 0 }   // exact: b - a < 2^64 when b > a
let mut __mainK: u64 = __tripK / k
for __mainK > 0 {           // k copies of the body, each ending with i = i + 1
    body; i = i + 1; body; i = i + 1; ..
    __mainK = __mainK - 1
}
for i < b { body; i = i + 1 }   // the remainder, at most k - 1 turns: the original loop
```

The trip count is computed in unsigned arithmetic, so a range that spans more than `i64::MAX`
values, or an empty or inverted one, is exact; `i < b + k` style conditions, which overflow near
`i64::MAX`, are never generated. `i` holds the same final value as before.

**Interleaved reductions.** A body of the form `s = s OP e(i)` where the result `s` is read only by
that statement may be split into `k` accumulators combined after the loop, which hides the latency
of `OP` across iterations. This reorders the arithmetic, so it is allowed only where the reordering
is exact:

- `& | ^`, everywhere: no overflow and associative;
- `+` and `*` on integers, only in a `wrapping fn`: wrapping arithmetic modulo 2^N is associative
  and commutative at every width, and the modifier says the wrap is the specification. Outside a
  `wrapping fn` the decided destination of RFC-0012 is checked-by-default arithmetic, where
  `(MAX + 1) - 1` traps and `MAX + (1 - 1)` does not: reordering would change whether a program
  traps. The rule is stated against that destination, which RFC-0012 section 9 marks as not
  implemented (plain integer arithmetic wraps today), so it stays right when it lands;
- never on `f64`/`f32` (rounding depends on order), never on money (`__money_*` trap on overflow),
  never on `/ % << >>`.

Interleaving pays only when `OP` has a latency above one cycle on the target (integer `*`, most
vector operations); the table carries a per-target list. Integer `+` and the bitwise operators,
single-cycle on current x86-64 and AArch64 cores, are not interleaved by default.

### 5.4 Refused, and reported

Loops that are not counted, bodies with `break`/`continue`/`return`, bodies over the size limit,
loops whose copies would push the function over its cap (the same caps as section 4.4), and loops
in a function with `#[no_unroll]` or the loop itself marked so. `continue` inside a copy would have
to jump to the next copy, which the AST cannot say.

### 5.5 Loops with vector code

There is no vectoriser to run before unrolling, so "unroll after vectorise" means: a loop whose body
uses explicit vector values is unrolled like any other, with its vector live values counted
against the 16 vector registers (14 when spilling). The table gives vector-bearing bodies factor 2 at
most: the ChaCha20 and SHA-256 kernels of `benches/simd/` already hold 16 to 24 live vectors, and the
spill heuristics of `docs/perf-simd.md` were tuned for exactly that pressure.

### 5.6 Bounds and the checked-by-default rule

There is no run-time bounds check to hoist: every index was proven on the source loop before this
pass. A copy of the body accesses the same element the original iteration would have, so the
proof still describes the code. A loop the checker could not prove was rejected before the
optimiser ran. The same holds for the divisor obligation and the constant-overflow check.

## 6. Determinism and observability

- **Fixed table.** Every threshold, factor and cap is a constant in `opt/table.rs`, keyed by target.
  Changing one changes the compiler fingerprint, so the build cache cannot serve a binary built
  under other thresholds.
- **Ordered traversal.** Call graph, SCCs, sites and loops are visited in source order with
  name tie-breaks. The passes iterate only over `Vec`s and `BTreeMap`s; a `HashMap` may be used for
  lookups, never iterated (its order is randomised per process).
- **No host input.** No CPU detection (AVX2 dispatch stays a run-time `cpu_has_avx2()` call), no
  environment variable, no time budget. A compile-time limit is a node cap, never a clock.
- **`-j` does not matter.** The passes run before the parallel emitter, on one thread.
- **Obfuscation.** The random key of `--encrypt-strings` is drawn by the driver and used only by
  codegen, after these passes, so an obfuscated build makes the same inlining decisions as a plain
  one.
- **Report.** `sondc --explain=opt FILE` (a new topic for the existing `--explain=` flag, which knows
  `decimal` and `frontier`) runs the pipeline through `opt::fold` and prints one line per decision,
  sorted by file and line, without emitting a binary:

```
inline  lib/any/crypto/cipher/chacha20.snd:80   cc_qr        yes  size=58 depth=1 literals=4
inline  lib/any/crypto/cipher/chacha20.snd:35   cc_rotl      yes  tiny size=9
inline  app.snd:41                              parse_item   no   recursive: parse_item -> parse_list -> parse_item
unroll  lib/any/crypto/cipher/chacha20.snd:19   full x4      trip=4 size=9
unroll  app.snd:88                              partial x4   size=11 remainder
unroll  app.snd:102                             no           body has `continue`
total   +612 nodes (+3.1%), largest growth chacha20_block 241 -> 803
```

  Unlike the other topics, which read the parsed tree, this one needs the passes that follow, so it
  returns after optimisation instead of right after parsing.
- **Compile time.** The passes are linear in the program plus the growth the caps allow. The
  superlinear consumer is the allocator's interference graph, which grows with function size: the
  per-function cap (4000 nodes) bounds it. `SONDC_TIMINGS` gains the marks `inline`, `unroll` and
  `fold`; the acceptance criteria (section 10) bound the total cost on the corpus.
- **Size.** Per-function and per-program caps (section 4.4); the report prints the growth.

## 7. Verification, debugging and coverage

- **Soundness.** Unchanged by construction: the passes run after `verify` and after every check.
  The verifier never sees optimised code.
- **Self-hosting (RFC-0020).** The Sond compiler must produce the same assembly as the Rust one,
  byte for byte, in every mode `ci/sondc-diff.sh` compares. The passes are therefore specified to
  the level of node weights, traversal order and fresh-name counters, and ported with the rest of
  the back half. The AST dump of RFC-0020 section 6.2 gains the attributes of section 8.
- **`--debug`.** Optimiser off. A debug build stays byte-identical with and without `--opt`, as
  RFC-0016 requires of its own instrumentation.
- **Coverage.** Optimiser off in `--coverage` builds, so the gate measures the basic blocks of the
  functions as written and the percentage cannot move with a threshold. Because the gate then runs
  unoptimised code, every test is also run a second time from an optimised `--test` build without
  coverage (section 9). Attributing coverage points in inlined copies back to their callee, as
  `lambda::written_in` does for lambdas, is possible later; it is not needed while the gate builds
  without the optimiser.
- **PIC16.** Off: one byte per local and the 8-bit immediates make frame growth the binding
  constraint there, and the emitter is separate.

## 8. Annotations

Attributes use the official attribute syntax, `#[...]`, defined in RFC-0001 section 4.2 and
implemented today for `#[feature(..)]` and `#[target_feature(..)]` (`parser/mod.rs`,
`parse_optional_target_feature`):

| Attribute | On | Meaning |
|---|---|---|
| `#[inline]` | a function | Inline at every site where it is legal, ignoring the size thresholds but not the caps. A function in a refused class (section 4.3) marked `#[inline]` is a compile error that names the reason. |
| `#[noinline]` | a function | Never inline it. For a frame that must show in a trace, a benchmark, or a function measured on its own. |
| `#[unroll(N)]` | a `for` loop | Unroll by `N` (2 to 64), with a remainder loop; `N` equal to a constant trip count unrolls fully. A loop that is not counted, or has `break`/`continue`/`return`, is a compile error that names the reason. |
| `#[no_unroll]` | a `for` loop, or a function (every loop in it) | Never unroll. |

There is no `#[inline(always)]`: the refused classes are errors already, and the caps are the only
remaining limit, which no annotation overrides. Attributes are validated in every build, and have
no effect where the optimiser is off. Loop attributes need the parser to accept an attribute
before a statement; today attributes are top-level only (RFC-0001 section 4.2 lists where an
attribute may appear, and phase 4 extends that list).

## 9. Tests and measurements

**Strict TDD.** Each rule above lands with a failing test first.

- **Shape (golden) tests, both targets.** In the style of `codegen/tests.rs` and the AArch64 tests
  in `codegen/aarch64.rs`: a tiny leaf called once leaves no `call` in its caller; `cc_rotl(x, 16)`
  inlined becomes a shift by `$16` / `#16`; a 4-turn constant loop leaves no back edge; a recursive
  function, an AVX2 callee from an SSE caller, a spawning callee and a callee with `asm` stay calls;
  an exported `pub fn` keeps its symbol in `nm -D` (`compiler/tests/obfuscation.rs` pattern).
- **Semantic equivalence.** (a) every `lib/**/*_test.snd` and every example with an expected result
  (`compiler/tests/compiled_program_behaviour.rs`, `tree_compile_check.rs`) runs from an unoptimised
  and an optimised build, and both must pass; `sond test` gains the second run. (b) a generated
  loop suite: trip counts 0, 1, k-1, k, k+1, 2k-1, inverted and empty ranges, bounds next to
  `i64::MIN` and `i64::MAX`, bodies with side effects through a `*T`, reductions in and out of a
  `wrapping fn`, on `u8`, `u32`, `i64` and `f64`; every case prints its result and the two builds
  must print the same bytes. (c) `compiler/tests/aarch64_parity.rs` runs with the optimiser on, so
  the two targets still agree.
- **Determinism.** The same program compiled with `-j 1` and `-j 8`, twice each, with `--opt`:
  identical bytes (`compile_jobs.rs` pattern). `ci/sondc-diff.sh` of the compiler against a copy of
  itself with `--opt`: `differ=0`.
- **Stack traces and debugging.** A `--debug` build is byte-identical with and without `--opt`; a
  backtrace through a `#[noinline]` function shows it; in phase 4, the inlined-frame table names the
  callee and the call line of a fault placed inside an inlined body.
- **Coverage.** `--test --coverage` output is byte-identical with and without `--opt`.
- **Benchmarks.** Kernels: ChaCha20, SHA-256 and the multi-buffer kernels of `benches/simd/`, the
  crypto library (`lib/any/crypto/`), `lib/any/json.snd`, `examples/host/tools/luhn/luhn.snd`, and
  the compiler's own compile time on generated programs. Method: as `benches/simd/run.sh` does,
  interleaved rounds (each round runs every variant once), at least 7, the median reported, on a
  quiet dedicated machine; each report names the CPU class only (for example "x86-64 without AVX2",
  "x86-64 with AVX2", "AArch64") and marks every figure MEASURED or ESTIMATED. No numbers are
  claimed here: no prototype was built. The expected direction (ESTIMATED): largest gains on
  call-dense helpers with constant arguments (ChaCha20's `cc_qr` and `cc_rotl`, byte loads with
  4-turn loops), small gains on code already dominated by memory traffic.

## 10. Phasing

| Phase | Scope | Acceptance | Effort |
|---|---|---|---|
| 1 | `--opt=1`, cache key, `opt::inline` for single-call-site and tiny leaf callees at statement-root sites, both targets; refusal list of 4.3 (including callees with contracts and multi-word returns); dead out-of-line copies dropped | Every lib and example test passes with and without `--opt`; determinism tests green; `--debug` and `--coverage` builds byte-identical with the flag; no benchmark slower by more than 2 % (median of 7); compile time on the corpus up by at most 10 % | M |
| 2 | Full unroll of constant range loops; `opt::fold` (integer literals, wrapping at the operand's width, never money or float; immutable scalar globals) | Generated loop suite equal in both builds; the chacha20 shape tests; same benchmark and compile-time bounds | S to M |
| 3 | Partial unroll with remainder; interleaved reductions under 5.3; the general cost model with loop depth; contract guards at inlined sites; struct and multi-value returns; structural counted-loop recognition; calibration of the table from measurements, then frozen | Equivalence and determinism suites green; measured speed-up reported per kernel and CPU class; no kernel slower; per-function caps never exceeded on the corpus | M to L |
| 4 | `#[inline]`, `#[noinline]`, `#[unroll(N)]`, `#[no_unroll]` and their errors; attributes before a `for` statement; `--explain=opt`; the `.sond_inline` table; the list of implemented attributes in RFC-0001 section 4.2 and `implemented-language-surface.md` updated | Error tests per attribute; explain output golden test; stack-trace test through an inlined body | M |

## 11. Resolved questions

1. **On by default: opt-in until phase 3, then on.** `--opt=1` turns the optimiser on during
   phases 1 to 3; once phase 3 passes its acceptance criteria it is on by default. `--opt=0` stays
   available at every phase, for comparisons and for anyone who wants the code as written.
2. **Flag spelling: `--opt=N`.** The `=` form of `--feature=` and `--min-coverage=` (the driver's
   search for the source file skips arguments starting with `-`, as explained in `lib.rs`), not
   `-O`.
3. **Coverage and debug builds stay unoptimised.** The optimiser is off in `--coverage` and
   `--debug` builds, and every test also runs once from an optimised build (section 9), so the
   optimised code is tested even though the coverage gate measures the code as written.
4. **Contract guards at an inlined site: kept.** Both guards run exactly as the call would run
   them; dropping guards of proven propositions is a separate policy decision for every function,
   inlined or not.
5. **Early `return` in a callee, `continue` in an unrolled body: refused.** The AST pass refuses
   them in phases 1 to 3. A backend-level inlined-block node with its own exit label is added only
   if the `--explain=opt` report over `lib/` shows these refusals among the most frequent.
6. **Reassociation scope: bitwise everywhere, `+ *` only in a `wrapping fn`.** The rule survives
   the move to checked-by-default arithmetic (section 5.3).
7. **Size budget: both caps.** A per-function cap and a whole-program cap (1.25x).
8. **PIC16: off** until that target asks for it.
9. **Attribute syntax: `#[...]`.** It is the official attribute syntax; RFC-0001 section 4.2
   defines it, and RFC-0003 writes its profile and hot-path annotations in it.
10. **`#[inline]` on a function that cannot be inlined: a compile error,** not a warning that can be
    missed.
11. **Inlined-frame table in plain builds: emitted by default,** dropped by `--strip` and the
    obfuscation flags.
12. **Target profiles (RFC-0003): deferred to their implementation.** When profiles are
    implemented, `kernel` weights size over speed and its stack bound is computed on the optimised
    frames (RFC-0003 section 3.1 says so). Until then the table is keyed by target only.

## 12. Contradictions found with existing RFCs (all resolved)

1. **Attribute syntax.** RFC-0001 section 4.2 defined only the location annotations `@server` and
   `@client`; RFC-0003 used `@profile` and `#[hot]`; the compiler implements `#[feature(..)]` and
   `#[target_feature(..)]`, which RFC-0001 did not define. Resolved: `#[...]` is the official
   attribute syntax. RFC-0001 section 4.2 now has the attribute production, says where attributes
   may appear and lists the ones implemented; RFC-0003 writes every annotation in that form.
2. **Run-time overflow.** RFC-0012 section 9 has read as if plain `+ - *` and unary `-` trapped on
   overflow in the generated code; the code generator traps only in the money intrinsics
   (`codegen/intrinsics.rs`), and `docs/implemented-language-surface.md` says the same. Resolved:
   RFC-0012 section 9 keeps checked-by-default arithmetic as the target, marked not implemented,
   and describes the code as it is (plain integer arithmetic wraps, only money traps). Section 5.3
   is correct under both.
3. **"Inlinable".** RFC-0030 section 4 said the specialised inner call is inlinable; no inliner
   exists. Resolved: RFC-0030 section 4 now says it is a direct call that nothing inlines today;
   phase 1 of this RFC is what inlines it.
4. **Stack bound of the `kernel` profile.** RFC-0003 section 3.1 has the verifier estimate stack use;
   inlining grows frames after verification. Resolved: RFC-0003 section 3.1 now computes the 4 KiB
   bound on the frames as emitted, after any inlining (resolved question 12). Not a conflict today:
   profiles are not implemented.

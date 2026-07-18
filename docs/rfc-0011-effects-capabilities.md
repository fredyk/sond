# RFC-0011: Effects and capabilities: the keystone that makes "Class A" unrepresentable

| Field       | Value                                                                 |
|-------------|-----------------------------------------------------------------------|
| RFC         | 0011                                                                  |
| Status      | Steps 1 to 6 implemented (light labels, see the end) |
| Date        | 2026-07-18                                                            |
| Authors     | Jhon Magdalena Vila                                                  |
| Motivation  | Everything downstream (the graph core, concurrency, on-chain safety, and closing debt #4/#5/#7) rests on one unbuilt mechanism |
| Related     | RFC-0000 (§5.3 effects, §6 capabilities), RFC-0008 (graph), RFC-0010 (concurrency), RFC-0009 (on-chain), bootstrap-debt-registry (#4/#5/#7) |

## 1. Why this is the keystone

Three later RFCs and half the debt registry all defer to the same unbuilt thing:

- **The graph core (RFC-0008)** decides parallelism by *effect conflict*: it cannot work
  without an effect algebra that names resources.
- **Concurrency (RFC-0010)** proves race-freedom by *capability disjointness*: it cannot work
  without capabilities.
- **On-chain safety (RFC-0009)** models account-write authority and re-entrancy as capabilities
  and effect ordering.
- **Debt #4** (`peek`/`poke`/`asm`/`syscall` are free), **#5** (kernel primitives free), **#7**
  (mutable globals) are exactly "ambient authority that should be a capability."

So effects+capabilities is not one feature among many; it is the mechanism RFC-0000 §6 calls
*"the thing that turns Class A into unrepresentable."* Until it lands, every guarantee above is
design, not fact. This RFC specifies it.

## 1b. The evidence: one relay, seven bugs

Porting a network relay from
fork-per-connection to Sond threads surfaced seven distinct bugs, all of the same family, all of
which this design turns into compile errors. They are not hypotheticals: each one was a real
failure of running code. Listed because a design forced by seven real bugs is worth more than one
argued from first principles.

**Unbounded blocking waits (four instances).** A `read`, an `accept`, a `write` and a `splice`,
each blocking with no deadline. When the peer stalls, the process hangs forever. None was visible
to the compiler; each was found by a process hanging at run time. The fix each time was the same
poll-with-deadline, applied by hand after the hang. Under this design a blocking wait is an
effect that must carry a **deadline** (or an explicit, auditable `no_deadline`), so all four would
have been compile errors the day the code was written. This is the strongest single argument in the
RFC: *the same bug, four times, in one component, none catchable today.*

**Allocation inside a thread (one instance).** Two threads sharing an address space both bump the
same arena pointer, an invisible race through raw `poke` on a mutable global (debt #4 + #7). It was
closed for the concurrency work by giving each thread its own arena, but the general statement is
this design's: allocation is a `Mem` effect on a capability, and two threads holding disjoint
capabilities cannot race, by the disjointness check of RFC-0010.

**Use-after-move into a thread (one instance).** `spawn pump(fd); close_fd(fd)` in one function
closes the descriptor out from under a live thread, because the continuation runs concurrently with
the child. The symptom is corruption, not an error. When `fd` is **moved** into the thread as a
capability, the parent no longer holds it, and `close_fd(fd)` in the parent is a compile error.

**`exit` inside a thread (one instance).** A connection worker's error paths call
`syscall(SYS_exit, N)` to kill *themselves*; ported into a thread, `exit` kills the *whole process*,
so one failed handshake would take down the relay and every other connection with it, silently.
`exit`/`exit_group` is a **process-termination effect**; inside a spawned body it is forbidden (or
replaced by a `task_return` that ends only the thread), so the catastrophe is a compile error.

> **Status: this case is ENFORCED** (`check::check_no_process_exit_in_spawn`).
> The checker models a `ProcExit` effect that propagates up the call graph:
> every function reachable transitively from a `spawn` target is inspected, and if any of them calls
> the exit syscall (by the `SYS_exit`/`SYS_exit_group` alias or the raw numbers 60/231) compilation
> fails with a message pointing at `task_return`. The same call in never-spawned code stays legal. It
> is the first of the seven turned from design into an enforced compile error; the general mechanism
> (declared effects + capabilities) is the rest of this RFC.

The through-line: **code written with process semantics does something catastrophic and silent when
moved into a thread.** Every one of the seven is ambient authority or an unbounded/irreversible
effect that the type system does not currently see. That is exactly what effects and capabilities
make visible.

The whole argument in one comparison: the same relay **without** the deadline fix accumulates
processes blocked in `read()` and zombies that are never reaped; **with** it, the process count
stays flat. The distance between those two outcomes is one missing effect the compiler could not
see. This RFC is how it learns to.

## 2. The two halves and the one link

- **Effect**: an *observable interaction*, reading/writing a resource, IO, nondeterminism.
  The *dynamic* fact of touching the outside world or shared state.
- **Capability**: an unforgeable *authority* to perform a class of effect on a resource. The
  *static* right. If you were not handed it, you physically cannot use it.
- **The link**: *a capability is the compile-time proof that an effect is permitted; the effect
  is the runtime act it authorizes.* Holding `Cap[FS, f]` is what lets a body carry
  `effects [FS(f)]`. No capability in scope ⟹ that effect cannot appear ⟹ the primitive that
  needs it does not compile.

**Resource identity = capability identity.** A resource is named by the capability instance
that governs it. Two effects conflict iff they name the *same capability instance* and at least
one writes. This collapses "how do we name a resource for conflict analysis" into "which
capability value", with no separate resource-naming machinery.

## 3. Effects: the surface

The `effects [ ... ]` clause already exists in the grammar (RFC-0001). This RFC gives it
meaning. Each entry is `Class` or `Class(resource)`:

```
fn transfer(from: Account, to: Account, amt: u64, db: Cap[Db])
    requires { balance(from) >= amt }
    ensures  { balance(from) == old(balance(from)) - amt }
    effects  [ Db(from), Db(to) ]
{ ... }
```

- **Purity is the empty set.** A function with no `effects` clause is *pure*: memoizable,
  freely reorderable, trivially parallel (RFC-0008 §5.3), safe to call from any thread.
- **Conflict lattice.** `read` vs `read` on the same resource: commute (concurrent). `write`
  vs anything on the same resource: ordered. Disjoint resources: always concurrent. This *is*
  the graph-core edge rule (RFC-0008 §5.2) and the thread-disjointness rule (RFC-0010 §3).
- **Resource granularity is mandatory, not optional** (the delta surfaced in RFC-0010 section 7, point 2):
  `Db(users)` and `Db(orders)` must be distinguishable, or the prover serializes all database
  work. The resource is a capability instance, so `db_users` and `db_orders` are different
  capabilities; granularity falls out of capability attenuation (§5).

## 4. Effect inference and polymorphism (so qwen need not annotate everything)

- **Private functions: inferred.** A non-`pub` function's effect set is the union of the
  effects of everything it calls plus the primitive effects it performs. The author writes
  nothing; the compiler computes it. (Ergonomics: a modest model should not hand-annotate every
  effect.)
- **Public functions: declared and checked.** A `pub fn`'s `effects` clause is part of its
  interface; the compiler proves the *inferred* effects are a subset of the *declared* ones.
  This is checked exceptions done right: internal inference, boundary declaration; the header
  (RFC-0006) exposes the effect signature so a caller reasons locally (RFC-0000 §3.3).
- **Effect polymorphism.** Higher-order functions carry an effect *variable*:
  `fn map(xs: [T], f: fn(T) -> U effects [E]) -> [U] effects [E]`. `map` over a pure `f` is
  pure; over an effectful `f` inherits `E`. Without this, `map`/`fold`/combinators would be
  either always-impure (useless for the graph core) or unable to call effectful bodies.

## 5. Capabilities: the surface

- **Zero-cost by default (phantom).** A capability is a compile-time token; proven present,
  erased at runtime (no runtime check, no allocation). It exists only to make the *type* of a
  function demand it. `peek`/`poke`/`syscall`/`asm` gain a required capability parameter; a
  function that lacks it cannot name them. **This closes debt #4 and #5**: raw memory, port
  IO, syscalls and kernel primitives become `Cap[Mem]` / `Cap[IO]` / `Cap[Kernel]`-gated:
  physically unusable without the grant.
- **The powerbox.** `fn main(root: Powerbox)` is the sole source of authority. Everything else
  receives capabilities *explicitly*; there is no ambient `open()` / global allocator / free
  syscall. Least authority by construction.
- **Attenuation (the workhorse).** From a capability you derive a *weaker* one:
  `readonly(c)` (drops the write effect), `scope(fs, "/tmp")` (narrows the resource),
  `split(c) -> (c1, c2)` for disjoint sub-resources. Attenuation is what feeds concurrency:
  `split` yields two capabilities the prover *knows* are disjoint, so the two threads that hold
  them cannot race (RFC-0010 §3). It is also least-privilege: hand a subsystem exactly the
  narrow capability it needs.
- **Runtime capabilities (rare).** When authority is decided dynamically (a plugin, a received
  handle), a capability may be a runtime value, but the *effect* it authorizes is still
  checked against the *type*; the value only decides *which* resource instance.

## 6. What this closes on the debt registry

- **#4 (free `peek`/`poke`/`asm`/`outb`/`syscall`)** → each requires the matching capability;
  ungated raw power becomes a compile error. The `unsafe` region (RFC-0003 §5) is where a
  capability is *minted* from nothing, audited once.
- **#5 (free kernel primitives)** → `interrupt fn`, `swtch`, `lidt`, port IO require
  `Cap[Kernel]`, available only under `@profile kernel`.
- **#7 (mutable globals)** → a module-level `let mut` is ambient mutable authority; it becomes
  a capability that must be threaded explicitly, or is forbidden. Non-local reasoning
  (action-at-a-distance) disappears because the mutation now appears in the effect signature.

- **Concurrency footguns (§1b)** → three more, each a real relay bug:
  - **Unbounded blocking wait** → a blocking `read`/`write`/`accept`/`splice` carries a wait
    effect that MUST declare a `deadline`, or an explicit audited `no_deadline`. Four hangs
    become four compile errors.
  - **Use-after-move into a thread** → a descriptor moved into a spawned body as a capability
    leaves the parent's scope; using it there (`close_fd(fd)`) no longer type-checks.
  - **Process termination inside a thread** → `exit`/`exit_group` is a process-termination effect
    forbidden inside a spawned body (a thread ends with `task_return`, which ends only itself), so
    a per-connection error path can no longer take down the whole relay.

## 7. Interaction with contracts

Effects and contracts compose: an effect can carry a contract on the *world*. `Db(users).write`
can `ensure` the row is persisted; the graph core and the caller reason about the post-state via
that ensures, not by tracing execution. Contracts describe the *value* result; effects +
their contracts describe the *world* result. Together they are the full spec RFC-0000 §3.1
means by "the unit of program is intent + contract + implementation."

## 8. Implementation plan (staged)

The subtlety here (inference, polymorphism, the capability/effect link, soundness) is the subtle
part of this design and the part that needs the most careful review.

1. **Effect lattice + inference over the existing IR**: compute a private function's effect
   set; a first primitive effect (`Mem` for `peek/poke`). No surface change; proves the
   machinery. TDD in `verify.rs`/a new `effects.rs`.
2. **Declared-effect checking on `pub fn`**: inferred ⊆ declared, surfaced in the header.
3. **Capability gating of the raw primitives** (#4): `peek/poke/syscall` demand `Cap[...]`;
   `main` gets the powerbox; thread it. This is the first *observable* guarantee.
4. **Attenuation + `split`**: unblocks concurrency's disjointness proof (RFC-0010).
5. **Effect polymorphism**: unblocks combinators and the graph core at scale.
6. **Resource-parameterized effects + the conflict lattice**: unblocks the graph core's real
   parallelism and #7.

## 9. Open questions

1. **Effect syntax for resources**: `Db(users)` names a capability *value* in a *type*
   position; does that need dependent-ish types, or a lighter "effect labels" scheme keyed to
   capability identity?
2. **Inference termination**: effect inference over mutual recursion is a fixpoint; is the
   lattice finite/fast enough for the qwen loop's speed requirement (RFC-0000)?
3. **Erasure vs. dynamic caps**: where exactly is the line between phantom (erased) and
   runtime capabilities, and does crossing it ever cost soundness?
4. **`old()` in effect contracts**: expressing "the world before vs. after" for an effect's
   ensures needs a pre-state snapshot notion; how heavy is that for the prover?
5. **Backwards fit**: the current corpus uses free `peek/poke/syscall` everywhere; gating them
   is a breaking change staged like the mandatory-coverage gate (`sondc` primitive stays
   ungated for bootstrap; the gate lives in the profile).

---

*This is the frontier. The graph core, race-free concurrency, and provably-safe on-chain code
are all cashing a cheque this RFC writes: an effect algebra that names resources, and
capabilities that gate them. It is the mechanism that finally makes RFC-0000's "impossible to be
wrong" mean "the authority to be wrong was never in scope."*

## One notation for capabilities and open effects

A capability is `Cap[X]`, with exactly one type argument (`Cap[FS]`, `Cap[Net]`); where RFC-0010 or
RFC-0007 write `Cap[FS, f]`, the second argument is dropped. (The one argument may carry a resource
label, `Cap[Db:users]`, and a read-only label, `Cap[Db:users:ro]`; see "Steps 4 and 6" below. It is
still one argument, never a second one.) `phantom type CapNet` and the `_cap_net: CapNet` parameter
of RFC-0000 and RFC-0001 are retired in favour of `Cap[X]`. Effects
are names that each program declares in `effects [..]`; the list of RFC-0001 (`DB` and others) is an
example, and `Concurrency` and `Log` need no listing there. The compiler does not check
capabilities yet.

## Implementation state

`compiler/src/effects.rs`: the effects of a function are inferred over the call graph (`peek*`/`poke*` are
`Mem`, `syscall` is `Kernel`, a callee brings its declared effects, or its inferred ones when it declared
none), and a function that writes an `effects` clause may perform nothing outside it (E2601; `effects []`
declares it pure). A function with no clause is not checked, which is how the corpus that predates the
clause keeps compiling (open question 5); `Function.declares_effects` tells an absent clause from an
empty one. Tests: `compiler/tests/effects.rs`. Not implemented: `Cap[X]` parameters, the powerbox,
attenuation, effect variables on higher-order functions and resource-indexed effects.

### Step 3, as far as it goes

`Cap[X]` is a type: a one-word token with a type of its own per effect (`Cap__X`), so a `Cap[FS]` cannot stand for a
`Cap[Net]`. A function that writes `effects [X]` must hold a `Cap[X]` parameter (E2602): the authority is in its
signature. A normal file cannot make a capability (E2603); a file declared `unsafe` mints one with a struct literal
(`Cap__Kernel { token: 0 }`), which is the one audited place. `main` is not asked to hold one. Still open: the
powerbox as the type of `main`'s parameter (the minting then happens once, in the runtime), gating `syscall` itself
behind `Cap[Kernel]` for every function (a function with no `effects` clause is still not checked, so the corpus
keeps compiling), attenuation (`readonly`, `scope`, `split`), effect variables and resource-indexed effects.

### Steps 4 and 6 as far as they go

Resources and attenuation use light labels: a resource is a label,
`Cap[Db:users]` for the capability and `Db(users)` for the effect; `Cap[Db]` / `Db` is the whole class.

- **Step 6, conflict lattice (E2604).** Two effects conflict when they share a class and either is on the whole
  class or both name the same resource (`effects_conflict`). The peers of a `par` and the `spawn`s of one function
  may not conflict. Effects without a label (`Log`, `Kernel`, `Mem`) are not compared, so the corpus that predates
  resources compiles unchanged.
- **Step 4, attenuation.** `let u = scope(c, "users")` narrows a capability held as a parameter (or made by an
  earlier `scope`) to one resource, in any file; it cannot widen (E2606) and a normal file still cannot mint (E2603).
  `split` is two `scope`s with different labels: the lattice knows they are disjoint, so their holders may run in
  `par`. Tests: `compiler/tests/effects.rs`. `scope` is recognized as a `let`'s value in a function body and in the
  bodies of `for`, `lock` and `arena`.
- **`readonly(c)`**: `let r = readonly(c)` turns `Cap[Db:users]` into `Cap[Db:users:ro]`, and the effect
  `Db(users:ro)` is a read of the resource. Readers do not conflict with each other, a reader conflicts with a writer
  (E2604), a read-only capability does not authorize the write (E2602) and cannot be widened back (E2606).
- **Notation, final.** The read-only label is written `:ro` (`Cap[Db:users:ro]`, `Db(users:ro)`);
  an earlier spelling, `r!ro`, is not part of the language. Labelled capabilities, `Cap[Db:users]`,
  are the final form of the one type argument of `Cap[X]`.
- **Step 5, effect polymorphism, by specialization.** A higher-order function takes a lambda and RFC-0030 specializes it
  per lambda, so the effects it performs are those of the lambda it was given: `effects []` on a function that is called
  with a lambda that does a `syscall` is refused (E2601), and with a pure lambda it compiles. No effect variable syntax
  is needed; tests `a_higher_order_function_*`.
- **Status:** steps 1 to 6 are implemented as far as the light-labels design goes. What stays outside: the powerbox as
  the type of `main`'s parameter, gating `syscall` itself for every function without an `effects` clause (the corpus
  keeps compiling), and a `scope` written anywhere but as a `let`'s value.

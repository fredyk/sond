# RFC-0010: Concurrency: data races are unrepresentable, so there is no memory model to get wrong

| Field       | Value                                                                 |
|-------------|-----------------------------------------------------------------------|
| RFC         | 0010                                                                  |
| Status      | Draft (exploratory)                                                   |
| Date        | 2026-07-18                                                            |
| Authors     | Jhon Magdalena Vila                                                  |
| Motivation  | Concurrency's hard part is not spawning threads; it is shared mutable state, the memory model, and deadlock, all of which a sound oracle can make impossible |
| Related     | RFC-0008 (graph core), RFC-0000 (§3.3 immutability, §5.3 effects, §6 capabilities), RFC-0003 (`swtch`) |

## 1. The real problem

Nobody struggles to *start* a thread. Concurrency is hard for three reasons, and all three
are correctness problems a prover can own:

1. **Shared mutable state** → data races (two threads, one location, one write).
2. **The memory model** → the semantics of racy access (sequential consistency vs. relaxed,
   acquire/release, fences). C++/Java spent decades here; almost no human reasons about it
   correctly.
3. **Synchronization bugs** → deadlock, lost wakeups, priority inversion.

Sond's stance is the same one it takes on nil (`Option`) and out-of-bounds: **do not make the
error catchable, make it unrepresentable.** If a data race cannot be *written*, then (2) (the
memory model) evaporates, because there is no racy access whose behaviour needs defining.
That is the headline: **Sond has no relaxed memory model to reason about, because
unsynchronized shared mutable access is a compile error.**

## 2. Two layers: declarative parallelism over an explicit substrate

Concurrency in Sond is two layers of one story:

- **Layer A, the graph core (RFC-0008): the model.** Most parallelism is *not written* at
  all; it is the partial order of a `graph { }`'s dependency edges, and the compiler proves it
  schedule-independent. The programmer never mentions threads. This is where 90% of concurrency
  should live.
- **Layer B, explicit threads: the mechanism.** The runtime that *executes* Layer A, and the
  escape hatch for genuinely imperative concurrency (a server's accept loop feeding workers, a
  kernel's per-core run queues). Layer A **compiles down to** Layer B; they are not rivals.

The rest of this RFC specifies Layer B (the substrate) because Layer A's safety proof
(confluence) ultimately rests on it.

## 3. The core rule: a thread sees only the capabilities it is given

Spawning is capability-scoped, structured, and scoped in lifetime:

```
spawn caps [handle] {
    // body: may touch ONLY the capabilities in `caps`
}
```

The compiler enforces, at compile time:
1. **Disjointness.** The child's *mutable* capabilities are disjoint from every other
   concurrently-live thread's mutable capabilities. Two threads that hold no overlapping
   mutable capability **cannot** race: there is no shared writable location. This is the
   whole game, and it is a capability set-disjointness check (RFC-0000 §6), not a runtime
   guard.
2. **Read sharing is free.** Immutable capabilities (the default, RFC-0000 §3.3) may be shared by any
   number of threads, immutable data has no race. So most sharing needs no synchronization
   *at all*.
3. **Structured lifetime.** `spawn` is lexically scoped and joined at scope exit (structured
   concurrency): no detached thread outlives the data it borrowed, no leak, no
   use-after-free of shared state. A thread cannot escape with a capability whose owner's
   scope has ended.

Consequence: the *default* concurrent program (pure/immutable-sharing threads) is race-free
**by the same proof that admitted the spawn**, with zero locks and zero fences.

## 4. When you must share mutable state: through a synchronization capability

Sometimes threads genuinely need shared mutable state (a work queue, a counter, a cache). Then
the mutation must pass through a **synchronization capability**, which is the *only* place an
inter-thread memory ordering exists:

- **`Mutex<T>`**: a capability that *serializes*. Acquiring it grants the inner `&mut T`
  capability for one lexical critical section; the type system ensures the inner capability
  cannot escape the section. Two writers are ordered by the lock, not racing.
- **`Channel<T>`**: message passing with *move* semantics: `send(v)` transfers ownership of
  `v` (the sender no longer holds it), so there is never shared access to the sent value. The
  actor model, made a capability.
- **`Atomic<i64>`**: the lock-free primitive (compare-and-swap, fetch-add) for the runtime
  and the scheduler; a capability with defined acquire/release ordering. The *only* place the
  hardware memory model surfaces, confined to a tiny audited core.

Because these are the **only** conduits for shared mutation, the compiler inserts the required
fences *exactly* at them and nowhere else. There is no user-visible relaxed ordering: outside a
sync capability, there is no shared mutable access to order.

## 5. Deadlock-freedom, proven

Locks bring deadlock. Sond makes it a compile-time obligation, not a testing exercise:

- Each lock capability carries a **rank** (a position in a partial order, declared or
  inferred). A thread may acquire locks only in strictly increasing rank. The prover rejects
  any path that could acquire two locks out of rank order: the classic cycle that causes
  deadlock cannot form. (This is the well-known lock-hierarchy discipline, but *checked*
  instead of documented.)
- With ranks enforced there is no acquisition cycle, hence no deadlock, the same shape of
  argument as the graph core's acyclic effect edges (RFC-0008 §5.2). A program whose locking
  cannot be shown acyclic does not compile.

## 6. Reconciliation with the existing surface

- **`swtch`** (RFC-0003, already implemented) is Layer B for the *freestanding/kernel*
  profile: a cooperative context switch between stacks. The concurrency model builds on it:
  a kernel scheduler is a `graph`/thread runtime over `swtch`, not a separate mechanism.
- **hosted** profile: Layer B is OS threads (`clone` + `futex`), which the arena allocator and
  the sync capabilities target. The graph-core scheduler (RFC-0008 §5.5) is a worker pool here.
- **on-chain** profiles (RFC-0009): single-threaded VMs, Layer B is trivial (one worker), and
  the graph core degrades to a topological linear run with identical result. Concurrency
  guarantees cost nothing there but still forbid the effect-ordering bugs (re-entrancy).

## 7. What was overlooked before this RFC (design deltas)

Writing this surfaced three things the earlier RFCs implied but never stated:

1. **The graph core (RFC-0008) has no runtime without this.** Its confluence proof presumes a
   scheduler that respects the DAG's edges; that scheduler *is* Layer B. RFC-0008 should
   reference this RFC as its execution substrate.
2. **Effect granularity gates all provable parallelism.** "This touches `Db`" is too coarse;
   the conflict analysis (graph edges *and* thread disjointness) needs "touches `Db` resource
   *users*" vs "`orders*`". The effect system (RFC-0000 §5.3) must name *resources*, not just
   effect *classes*, or the prover serializes far more than necessary. This is a concrete
   requirement on the effect design, not a nicety.
3. **The memory-model sidestep is a first-class selling point, not a footnote.** "No relaxed
   memory model because races are unrepresentable" is as strong a claim as "no null"; it
   should sit next to the four pillars, not be discovered here.
4. **The allocator is the race the guarantee forgets (surfaced building the stdlib).**
   "Races unrepresentable" presumes *all* shared mutable state flows through tracked mutable
   capabilities (§4). But the stdlib's foundation, the bump **arena** that `Bytes`/`Vec`/`Map`
   (and thus every crypto/HTTP/PQ program) allocate from, is a raw `i64` bump pointer in a
   module global, mutated with `poke64`. That is *below* the capability system (registry #4 free
   `peek/poke` + #7 mutable globals), so two Layer-B threads that both allocate race on the bump
   pointer, and the race is **invisible** to the analysis: it is not a typed capability, so
   nothing flags it. The guarantee has a hole at the very bottom of the tower. Why nothing breaks
   *today*: the only shipped concurrency is **fork-per-connection** (the HTTP/secure-echo demos),
   separate address spaces, so each process has its own arena. Real threading (`clone`, shared
   address space) races on the first two concurrent `alloc`s. **Direction: thread-local arenas**:
   each Layer-B thread gets its own bump region seeded at spawn, so allocation needs no
   synchronization and stays race-free *by construction* (no shared writable location), keeping
   the claim true down to the allocator; a handle crosses threads only by `Channel<T>` move, which
   must copy/relocate the bytes (or the arena is split into a shared-immutable pool + per-thread
   scratch). The alternative (one global arena behind a lock) reintroduces a serialization point
   on every allocation and a real (if audited) synchronized-mutable core. Either way this is a
   **precondition** for turning on hosted threads, not an afterthought: the allocator must pick its
   story before Layer B ships, or the headline guarantee is false at the foundation.

5. **The continuation runs concurrently with the children (surfaced porting a relay).**
   `spawn` starts a thread and the join happens at the END of the spawning function, so every
   statement AFTER a `spawn` in that function runs **in parallel** with the thread, not after it.
   This is the whole point of a structured-concurrency scope, but it reads sequentially and bites:
   `spawn pump(fd); close_fd(fd)` in one function closes the descriptor UNDER a live thread, and the
   symptom is random corruption, not a clean error. The discipline is to put the spawns in their own
   small function and let the CALLER release the resources, since the caller only resumes once the
   join is done. This is a third footgun the capability system closes at compile time: if `fd` is
   MOVED into the thread as a capability, the parent no longer holds it and `close_fd(fd)` in the
   parent is a compile error, exactly like the shared-arena race and the unbounded waits. One relay,
   three instances, all the same argument: capabilities + effects turn silent corruption into a
   rejected program.

## 7b. Thread-local arena: IMPLEMENTED (register-based)

**Status: implemented.** The allocator now bumps a per-thread
control block through the reserved `%r15`, seeded at every entry point and at each `spawn`; the whole
standard library plus a concurrent-allocation race test (`examples/host/concurrency/thread-arena`)
pass, so allocation inside a spawned thread is safe and the guard is gone. The analysis below is why
this mechanism, and not the others.

Point 4 of section 7 named the direction; this is how. The allocator (`heap_alloc`) bumps a shared global,
so the moment two threads allocate they race. Each thread needs its own bump region. Three ways to
reach a per-thread arena pointer, and only one survives the hosted target.

**TLS via `%fs` (rejected for hosted).** The natural answer is a thread-local variable read through
the `%fs` segment base, set per thread with `CLONE_SETTLS` or `arch_prctl(ARCH_SET_FS)`. It is
clean on freestanding, where Sond owns `%fs` entirely. It is a trap on hosted: a program linked
with `cc` shares its address space with glibc, which owns the `%fs` TLS block (errno, the stack
canary, its own bookkeeping) and lays it out at offsets Sond does not control. Writing our own
`%fs:offset` corrupts glibc's TLS. Since a typical consumer, such as a network relay, is a hosted process,
this path is out for the profile that matters.

**A dedicated register (chosen).** A callee-saved register is thread-local for free: every thread
has its own register file. Reserve one, say `%r15`, as "the current arena pointer", so
`heap_alloc` bumps through it instead of through a global. `main` seeds it with the default arena at
startup; `emit_spawn` seeds the child's copy with a fresh `mmap`'d arena right after the clone,
before the thread body runs. No TLS, no `%fs`, no glibc collision, and it works identically on
hosted and freestanding.

The costs, all real and all bounded:
- `%r15` leaves the general pool. `emit_spawn` currently stages spawn arguments in `%rbx`/`%r12..%r15`;
  it drops to `%rbx`/`%r12..%r14` (four argument slots, still enough for the relay's two-fd calls).
- Every function must preserve the arena register. It is callee-saved, so ordinary calls already do;
  the discipline is that no codegen path may clobber `%r15` for scratch. This is the one invariant to
  test hard, because a single violating path is silent heap corruption.
- The allocator, written in Sond today (`lib/x86_64/linux/heap.snd`), reads a global. It needs a
  compiler intrinsic to read/write the arena register, or a small `asm` shim, since Sond source
  cannot name `%r15`.

**Handing an allocation across threads.** Once arenas are per-thread, a `Bytes` allocated in one
thread lives in that thread's arena, which is freed when the thread ends. Moving it to another
thread (through a channel, later) must copy the bytes, or the receiver holds a pointer into a dead
arena. That is a channel-semantics question, deferred with channels; the register-arena change does
not need it, because this slice only makes *intra-thread* allocation safe, which is what lifted the
former no-allocation-in-spawn guard (now removed).

Test plan for the slice: a spawned body that allocates (a `Bytes`) and a concurrent allocation in
the parent, run under a race detector or with enough iterations to expose a shared-bump race, must
produce disjoint, uncorrupted allocations. Only then is the guard removed.

## 7c. `exit` inside a spawned body: ENFORCED (process-termination effect)

**Status: enforced** (`check::check_no_process_exit_in_spawn`).
This is the fourth footgun from the same relay, and the first one closed by an actual effect rather
than a structural guard. Under process-per-connection semantics a connection worker's error paths
call `syscall(SYS_exit, N)` to end *themselves*; ported into a thread, `exit` ends the *whole
process*, so one failed handshake would tear down the relay and every other live connection with it,
silently.

The checker models a `ProcExit` effect that propagates up the call graph: every function reachable
transitively from a `spawn` target (including through nested spawns) is inspected, and if any of them
calls the exit syscall (by the `SYS_exit`/`SYS_exit_group` alias or the raw numbers 60/231) the
program does not compile. The error names the offending function and points at ending the spawned
body by returning (a `task_return`, which ends only that thread) instead of exiting the process. The
same call in never-spawned code stays legal: a normal program exits its own process on purpose, and
a helper reached only off the spawn path is untouched. This is the general effect mechanism (RFC-0011)
applied to its first concrete case: an effect inferred through the call graph and forbidden under a
context.

## 8. Honest limits

- This model **presupposes the effect + capability system** (RFC-0000 §5–6), which is *mostly not
  yet implemented* (it is on the bootstrap debt registry as the mechanism that turns Class A into
  "unrepresentable"). Its **first case has landed**: `exit` inside a spawned body is now a compile
  error (§7c), a single `ProcExit` effect propagated up the call graph. The rest, the mandatory
  deadline on blocking waits and the capability move that closes use-after-move, is still design.
  Until they land, most of the concurrency safety here is manual discipline, the guarantees are the
  target, not yet today's full reality.
- A tiny **trusted core** remains: the `Atomic` primitive and the scheduler's lock-free queue
  are the irreducible place where the hardware memory model is real; they are audited once, and
  everything above them inherits the safety. (You cannot bootstrap synchronization out of
  nothing, but you can confine it to a few dozen proven lines.)
- **Fairness and progress** (starvation, livelock) are *liveness*, not safety; the prover
  guarantees safety (no race/deadlock) but scheduling fairness is a runtime property, stated
  but not proven in v1.
- Proving disjointness across dynamically-created capabilities (not just lexical ones) is the
  hard research edge; v1 targets lexically-scoped structured concurrency, where disjointness
  is decidable.

## 9. Open questions

1. **Rank inference vs. declaration** for locks: can the compiler infer a sound lock order
   from the call graph, or must the programmer declare ranks?
2. **`Mutex<T>` as a capability transform**: is "acquire grants inner `&mut` for a scope"
   expressible in the current value/pointer receiver model, or does it need new surface?
3. **Cancellation.** Structured concurrency needs scoped cancellation/timeouts: is that an
   effect (`Cancel`) the child observes, and how does it interact with holding a lock?
4. **Async/await vs. threads.** Do we need stackless coroutines (for millions of connections)
   as a *third* Layer-B form, or does the graph core + a thread pool subsume them?
5. **Relaxed atomics.** Do we ever expose acquire/release/relaxed to the user (for a
   hand-rolled lock-free structure), or keep `Atomic` sequentially-consistent-only and force
   everything else through `Mutex`/`Channel`?

---

*Exploratory. It defines the destination: a language where a data race, a deadlock, and a
memory-ordering bug are compile errors, because the only shared mutation is through capabilities
the compiler can order, and everything else is immutable or disjoint. It rests on the effect +
capability system, which is the next real implementation frontier.*

## How a spawn is written

`spawn { .. }` with a block is the form; `spawn f(args)` is sugar for `spawn { f(args) }`. `go` is
retired. Both forms are written, and the block captures by value (next section). The capabilities a task uses are captured by the block, as for any closure, and are not
listed after the keyword: where section 3 writes `spawn caps [handle] { }`, read `spawn { }` with
the capability captured from the enclosing scope.

## Both forms of spawn, and what the block captures

**Status: IMPLEMENTED** (`compiler/src/parser/mod.rs`, `compiler/src/lambda.rs`,
`compiler/tests/spawn_block.rs`). Both forms are written, neither is sugar to avoid:

```
spawn work(buf)          // the call form stays
spawn {                  // the block form
    let n = count(buf)
    report(n)
}
```

- **Captures by value, copied at the spawn.** Every variable of the enclosing function the block
  names is copied when the `spawn` statement runs, exactly as an argument of `spawn f(args)` is
  evaluated there. A later assignment in the parent (`let mut n = 3; spawn { use(n) }; n = 9`)
  does not reach the thread, which keeps 3; so, unlike a lambda, a captured `let mut` that the
  parent assigns later is not refused (no E3001: the copy is made where the block is written).
- **A captured struct travels by value**, under the same rules as a struct argument of a call.
- **A captured pointer, slice or view is shared, not copied**: what it points at is the same
  memory for the parent and the thread. The race checker (§1, §3, §4) sees the block as it sees
  `spawn f(p)`: two blocks that write through the same captured `*T`, or a block that writes while
  the parent reads after the spawn, are the same compile error as with the call form, and the
  message names the variable and "the spawn block".
- **The block cannot assign to a captured name** (E3002): it holds a copy, so the assignment would
  be lost. Write through a captured pointer, or send the value on a channel.
- A captured name needs a known type (E3004), as for a lambda: `let n: i64 = ..`.
- The join is unchanged: every thread a function spawns, block or call, is joined at the end of
  that function (§7 item 5), and `exit` inside a block is refused like inside a spawned function
  (§7c).

How it is built: the parser reads `spawn { .. }` as a lambda without parameters called where it is
written; the lambda pass (RFC-0030) lifts it to a function `spawn_blk_<n>` whose parameters are
the captures, and the statement becomes `spawn spawn_blk_<n>(captures)`. Every later pass (races,
effects, exit-in-spawn, codegen) sees only the call form.

`par` keeps its peer calls (`par f() ~~ g()`); a block peer is not part of this decision.

# Arithmetic intrinsics and register allocation (x86-64)

What changed in the code generator, why it is shaped the way
it is, what proves it, and what it buys on integer- and crypto-heavy Sond.

## The starting point

The x86-64 backend lowers the AST straight to AT&T text. There is no IR: every expression leaves
its value in `%rax`, every local and parameter lives in an `N(%rbp)` slot, and a binary operator
pushes its left operand and pops it back. The `keccak_f1600` of a TLS stack written in Sond compiled to 1620 instructions,
534 of them `push`/`pop`, plus 406 frame-slot accesses. The language had no way to say a 128-bit
multiply, a rotate or a byte swap, so crypto code spelled them as shift-and-or expressions.

## 1. Arithmetic intrinsics

`compiler/src/intrinsics.rs` is the one table both backends and the checks read: name, arity,
result kind and the result's value range. The intrinsics and their lowering are documented in
`docs/implemented-language-surface.md` ("Arithmetic intrinsics").

- `mulhi_u64/mulhi_i64/mullo_u64/mullo_i64`: `mulq`/`imulq` (x86-64), `umulh`/`smulh`/`mul` (AArch64).
- `rotl64/rotr64/rotl32/rotr32`: `rol`/`ror`, an immediate when the amount is a constant; `ror` on AArch64.
- `bswap64/bswap32/bswap16`: `bswap`/`rolw $8`; `rev`/`rev16`.
- `clz64/ctz64`: `bsr`/`bsf` with a branch-free `cmovz` fix-up for zero; `clz`/`rbit+clz`.
- `popcount64`: `popcnt`; `cnt`+`addv`.
- `addc_u64/subb_u64`: `adc`/`sbb` + `setc`; `adcs`/`sbcs` + `cset`. The carry chain is the
  carry-out function of `a + b + c`; the sum itself is the ordinary wrapping `+`.

Decisions:

- **Total functions, known ranges.** No argument is invalid, so no intrinsic adds a proof
  obligation. The table carries each result's range, and both the interval analysis
  (`check.rs`, `expr_range`) and the symbolic verifier (`verify.rs`, `eval_call`,
  `index_bounded_by_structure`) use it: `t[popcount64(x)]` is proven in bounds for a 65-entry
  table and refused for a 64-entry one, and `100 / popcount64(x)` is refused as a possibly zero
  divisor while `x / (popcount64(x) + 1)` is proven. Intrinsic names are reserved.
- **No `lzcnt`/`tzcnt`.** On a CPU without ABM/BMI1 (every Intel core before Haswell) those
  encodings run as `bsr`/`bsf` and return a different number
  without faulting. The first implementation used them; the semantics tests failed on a
  pre-Haswell machine and passed on a newer CPU. `bsr`/`bsf` + `cmovz` is correct on every x86-64 CPU.
  `popcnt` (x86-64-v2) is kept.

## 2. Register allocation

### Why not linear scan over an IR

There is no IR to scan, and building one means rewriting the backend. A pure stack-to-register
peephole cannot see across basic blocks, so it cannot keep a loop variable in a register. The
chosen design allocates over the text the backend already emits, with the CFG and liveness of a
real allocator.

### What the backend now emits

- **Leaf operands in place.** When the right operand of a binary operator is a 32-bit literal or
  a local, the instruction reads it directly (`addq $3, %rax`, `xorq -16(%rbp), %rax`). A constant
  shift is an immediate (`shlq $7, %rax`; the count is masked to 6 bits, exactly what the CPU
  does with `%cl`).
- **Virtual temporaries instead of push/pop.** Where an operand had to be set aside while the
  other was evaluated, the backend writes `movq %rax, %vtN` / `movq %vtN, %rcx`. Binary
  operators, indexing, stores, pokes, `addc_u64`/`subb_u64` and `atomic_cas64` use them.
- **Addressing modes.** `a[k]` with a constant `k` is a displacement (`24(%rax)`); a variable
  index is a scaled address (`(%rax,%rcx,8)`). Neither shifts or adds.

### The allocator (`compiler/src/codegen/regalloc.rs`)

Runs on each function's text right after it is emitted.

1. Parse each instruction into its uses and definitions, explicit and implicit: `call` clobbers
   every caller-saved register, `syscall` reads its six argument registers and writes `%rcx` and
   `%r11`, `div`/`mul`/`cqto` use `%rdx:%rax`, variable shifts use `%cl`, `rep movs`/`stos` use
   `%rcx`/`%rsi`/`%rdi`, `cmpxchg` uses `%rax`, `cpuid` writes `%rbx`. Sub-registers alias their
   64-bit register.
2. Global backward liveness over the CFG the labels and jumps spell out.
3. Chaitin interference: a definition interferes with everything live after it, except the
   source of a copy. Greedy colouring by use count weighted 10x per loop nesting level (loops come
   from back edges), with copy preferences so a parameter stays in the register it arrived in.
4. Rewrite. A coloured slot or temporary becomes its register. An uncoloured slot stays in its
   home slot, and an uncoloured temporary gets a new frame slot. Every callee-saved register the
   function now writes is saved below the frame on entry and restored before teardown.

Allocatable: `%rsi %rdi %r8-%r11` (free), then `%rbx %r12-%r14` (one save and restore each).
Never `%rax %rcx %rdx` (the accumulator scheme's scratch), `%rsp %rbp`, or `%r15` (the arena
pointer).

**Soundness is by refusal.** A slot is promoted only if every access to it is a whole 8-byte
operand of a modelled instruction, no `lea` takes its address, and no other frame access
overlaps its bytes. Float locals (`movsd`), narrow accesses and address-taken arrays stay in
memory on their own. Promotion is off for the whole function on:

- any instruction the pass does not know;
- a bare `%rbp` handed elsewhere (the debugger reads frames through it);
- an indirect or out-of-function jump;
- inline `asm` (the backend emits a marker before it);
- `--debug` builds, interrupt handlers, and functions that spawn threads.

With promotion off, temporaries are still lowered to slots, so the output always assembles.

### The peephole

After allocation, a liveness-checked peephole removes what expression-at-a-time lowering leaves:

- `movq A, %rax; movq %rax, B` becomes `movq A, B` when `%rax` dies;
- `movq A, %rcx; OP %rcx, %rax` becomes `OP A, %rax` when `%rcx` dies;
- a zero extension right after a 32-bit load goes;
- a `movq %rax, R; movq R, %rax` round trip goes;
- a move into a dead register goes.

Its liveness treats `ret` as reading the return registers and every callee-saved register, so it
cannot delete a restore. Memory-to-memory forms and out-of-range immediates are never formed. A
function the analysis cannot fully model is left untouched.

### A latent bug the allocator exposed

`atomic_cas64` used `%r12` as scratch without saving it. That was harmless while nothing else
held a value in `%r12`, and a live corruption once the allocator hands `%r12` to a local. It now
uses only caller-saved scratch, with a test.

## Tests

Strict red/green throughout. Every new test failed before its change.

- `compiler/src/intrinsics.rs` (unit): table invariants, arity and resolution errors, reserved
  names, the divisor and bounds proofs above, and `ensures` proven from the ranges.
- `compiler/src/codegen/intrinsics_tests.rs`:
  - semantics on 0, 1, all ones, the sign bit, `i64::MAX`, two irregular patterns and the 32-bit
    mask, with rotate amounts 0, 1, 7, 31, 32, 33, 63, 64, 65 and -1. Each case runs through a
    wrapper (arguments in registers) and inline (constants). Expected values come from Rust's
    `u64`/`u128` methods, never a hand-written table;
  - each intrinsic is its instruction and never a call; constant rotates are immediates;
  - no ABM/BMI1 encoding is emitted;
  - the AArch64 text for every intrinsic.
- `compiler/src/codegen/regalloc_tests.rs`:
  - hand-written function text: what is promoted, what must stay in memory (address taken, narrow
    access, overlap), registers written by `syscall`/coverage/`div`, unknown instructions, a bare
    frame pointer, loops, callee-saved save and restore, and the peephole's rewrites and refusals;
  - end to end: no stack traffic in a keccak-like round, locals in registers across a loop,
    values live across calls, more live values than registers, callee-saved registers handed back
    intact, typed-view element access at every width, and an index assignment whose value changes
    the index.

Suites, against the previous compiler:

- a newer x86-64 machine (with ABM/BMI1): `cargo test --no-fail-fast --tests` passes everything
  except tests whose toolchain that machine lacks: the two Windows PE tests and the `tree_compile_check` entries for UEFI and PIC16
  (no mingw `cc`, no `gpasm`), and `versioned_tree` (`git` cannot read the checkout there);
- stdlib, every `lib/**/*_test.snd` with the final compiler (the newer machine; the same count on the
  pre-Haswell machine before the peephole change): 105 green, 1 red
  (`params_pg_test.snd`, which starts a PostgreSQL container through docker and is red with the previous compiler too);
- the intrinsic semantics tests also run on a CPU without ABM/BMI1, which is how the
  `lzcnt`/`tzcnt` problem above was caught.

## Results

Measured on a pre-Haswell x86-64 machine without ABM/BMI1. Three builds of the same
sources, run interleaved for 7 rounds; each cell is the median, in nanoseconds per operation:

- **before**: the previous compiler, the TLS stack's crypto unchanged;
- **after**: the new compiler, the TLS stack's crypto unchanged;
- **after-intr**: the new compiler, with the TLS stack's Keccak, ChaCha20 and SHA-256 with their shift-and-or
  rotates and byte swaps replaced by `rotl64`/`rotl32`/`rotr32`/`bswap32` (29, 32 and 592
  mechanical rewrites in a scratch copy).

| benchmark | before | after | after-intr | after | with intrinsics |
|---|---:|---:|---:|---:|---:|
| keccak_f1600 | 7637 | 3613 | 2832 | 2.11x | **2.70x** |
| X25519 scalar mult | 933093 | 696923 | 691571 | 1.34x | **1.35x** |
| ChaCha20 1 KiB | 101585 | 48010 | 23118 | 2.12x | **4.39x** |
| SHA-256 1 KiB | 104200 | 90428 | 63360 | 1.15x | **1.64x** |
| Poly1305 1 KiB | 8920 | 4533 | 4556 | 1.97x | 1.96x |
| ML-KEM-768 KeyGen | 667256 | 268295 | 233018 | 2.49x | 2.86x |
| ML-KEM-768 Encaps | 720704 | 294886 | 252778 | 2.44x | 2.85x |
| ML-KEM-768 Decaps | 868219 | 353713 | 310765 | 2.45x | 2.79x |
| ECDSA P-256 verify | 33534227 | 12156174 | 11391513 | 2.76x | **2.94x** |
| ECDSA P-384 verify | 91752859 | 32453012 | 33929882 | 2.83x | 2.70x |
| P-256 sign (RFC 6979) | 37674861 | 13600495 | 13415608 | 2.77x | 2.81x |
| handshake X25519 | 4510372 | 3414184 | 3315169 | 1.32x | 1.36x |
| handshake X25519MLKEM768 | 7150656 | 4360878 | 4228982 | 1.64x | 1.69x |
| Let's Encrypt chain verify | 181723945 | 62225430 | 63075558 | 2.92x | 2.88x |
| json_parse x200 (non-crypto) | 3450789 | 2594691 | 2568780 | 1.33x | 1.34x |
| luhn x20000 (non-crypto) | 16867732 | 13574356 | 13581141 | 1.24x | 1.24x |

The non-crypto benchmark (`json_parse` from `lib/any/json.snd` over a 200-object document, and
`examples/host/tools/luhn`) gains 1.24x to 1.33x from the allocator alone.

Instruction counts in the TLS stack's hot functions (its post-quantum bench binary; total / push+pop):

| function | before | after |
|---|---:|---:|
| keccak_f1600 | 1620 / 534 | 854 / 2 |
| cc_xor_block (ChaCha20) | 2093 / 670 | 1301 / 2 |
| sha256_compress | 21114 / 8130 | 13608 / 2 |
| fe_mul (X25519) | 1576 / 564 | 929 / 2 |
| x25519 | 12375 / 4342 | 7507 / 20 |

X25519 gains least. Its push/pop is gone too, so the working hypothesis (not yet tested by
intervention) is that its radix-2^25.5 field arithmetic, 10 limbs and 32x32 multiplies, is bound
by register pressure and multiply count. The 64-bit-limb rewrite below is the test.

### The TLS stack's own test suite

Its suite (`sond test` on every `*_test.snd`) was run unchanged, on a
scratch copy with the intrinsic rewrites applied and the new toolchain: **`SUMMARY pass=117 fail=0`**.

## What remains

- **SIMD.** No vector registers yet. ChaCha20, SHA-256 and Keccak in Go and OpenSSL are
  SSE/AVX2. That is the remaining gap on those three, and it needs vector types in the language,
  not only in the backend.
- **64-bit limbs in the TLS stack's field arithmetic.** P-256 (30-bit-limb Montgomery) and X25519
  (radix 2^25.5) still multiply in 32-bit pieces. With `mulhi_u64`/`addc_u64` they can move to
  4x64 and 5x51 limbs, a rewrite of `ecp.snd` and `x25519.snd` that is library work, not compiler
  work.
- **Register pressure.** Keccak's 25 lanes and SHA-256's schedule exceed the 10 allocatable
  registers. The coldest values stay in their home slots. Making `%rcx`/`%rdx` allocatable
  between their implicit uses, and live-range splitting, would cut the remaining slot traffic.
- **AArch64** has the intrinsics but not the allocator; it still uses its push/pop scheme.
- **The 7th+ call arguments and spawn arguments** still go through the stack (they must). The
  argument registers are staged through `%rax` rather than computed in place.
- **Windows and UEFI.** Under the Microsoft ABI `%rsi`/`%rdi` are callee-saved. Sond code already
  clobbered them before this change (argument passing). The allocator does not make that worse,
  but a Sond function called back from Microsoft-ABI code still has to save them.

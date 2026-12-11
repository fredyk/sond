# Register allocation, round 2 (x86-64)

Follow-up to [perf-intrinsics-and-register-allocation.md](perf-intrinsics-and-register-allocation.md).
Goal: close the gap to Go on the crypto kernels a TLS stack runs (P-256/P-384 verify, SHA-256,
ChaCha20, Keccak, X25519, ML-KEM) without regressing the stdlib or the non-crypto benches.

## Step 1: `%rcx` and `%rdx` are allocatable

The accumulator scheme staged every right operand in `%rcx` and used `%rdx` as scratch, so
neither was ever given to a value. Now:

- A computed right operand is held in a temporary the allocator places, and the operation reads
  it there (`OP %vtN, %rax`). A leaf operand (a local, a literal that fits, a constant-index
  element) is read in place. Only a variable shift or rotate count still goes to `%cl`, which the
  ISA requires.
- `div`/`idiv` take the divisor from that temporary. A literal divisor is moved into one, because
  the ISA has no immediate form. `mulhi`, `mullo`, `addc`/`subb` do the same.
- `ret` reads `%rdx` only when the function returns a two-word struct. The epilogue marks that
  case with `# sond:ret %rdx`. Without this, `%rdx` was live everywhere and never allocated.
- Allocatable registers: `%rsi %rdi %r8-%r11 %rcx %rdx`, then `%rbx %r12-%r14`, 12 in all.
  Implicit writers (`mul`, `div`, `cqto`, variable shifts, `syscall`, `call`, `rep`) keep a value
  out of a register they clobber while the value is live across them, through the same
  interference edges as before.

## Step 2: spill choice and the peephole

**Colouring.** Greedy colouring by weight let a long-lived value take a register ahead of the
short temporaries it overlapped. Under pressure (SHA-256's message schedule) the temporaries then
spilled, which doubled the frame traffic. The allocator now uses Chaitin-Briggs:

- simplify the low-degree nodes;
- when only high-degree nodes are left, push one optimistically, cheapest first by
  `weight / (degree + 1)`, where weight is the uses times 10 per loop level;
- select, preferring a copy partner's register.

A value spills only when it really finds no colour.

**Peephole** (liveness-checked, after allocation):

- *Retargeting.* A value computed in `%rax` and then copied to `R` is computed in `R` from the
  start, when `%rax` dies at the copy and nothing in between names `R` or uses `%rax`
  implicitly. The reverse also holds: `movq R, %rax; OP.. %rax` works on `R` in place when `R`
  dies there.
- *Copy forwarding.* In `movq A, B; OP ..B..`, OP reads `A` when it is the last reader of
  that `B`. This removes copy chains and loads through a copied base.
- *Commutation.* `movq X, A; OPc R, A; movq A, Y` becomes `OPc X, R; movq R, Y` for a
  commutative `OPc` when `R` and `A` die. Keccak's chi gains one instruction per lane.
- *32-bit operations.* `OPq X, R; movl R32, R32` becomes `OPl X32, R32` when nothing reads the
  64-bit operation's flags (ChaCha20, SHA-256).
- *Store forwarding.* `movq R, M; OP M, X` reads `R`. This takes a store-to-load forward off the
  critical path: ChaCha20's quarter round had two per round.
- *Slot forwarding* (only when the frame slots are the function's own: not in `--debug` builds,
  interrupt handlers or functions that spawn threads). Within straight-line code, a slot read
  while a register still holds what was last stored to it or loaded from it is read from that
  register. That knowledge is forgotten when the register is written, when an overlapping slot
  is stored to, and at any store through a pointer, any call and any label.
- *Dead slot stores* (same condition, and only when the frame is reached through plain
  `N(%rbp)` operands alone: no `leaq` of a slot, no indexed form, no copy of `%rbp`). Within
  straight-line code, a whole-word store to a slot that a later whole-word store overwrites,
  with no read of an overlapping slot and no memory access through a pointer in between, goes.
- `set<cc> %al; movzbq %al, %rax; cmpq $0, %rax; je L` becomes `j<!cc> L`.
- `movq X, %rax; cmpq Y, %rax` becomes `cmpq Y, X`.
- A reload right after its store, a move to itself, and a dead move, extension or `set<cc>` go.
  An extension is dropped only from a register, because a load may be a device read.
- A zero extension right after a 32-bit write goes. A 32-bit shift or rotate counts as a write
  only with a nonzero immediate count.

**Lowering.** A pure right operand is evaluated before a leaf left one, so the left is read
straight into `%rax` instead of being held. `&`, `|` and `^` of two values that are canonical at
the result's width are not re-extended. A 32-bit rotate by a nonzero constant needs no
extension first.

## Step 3: carry chains stay in the carry flag

Multi-limb kernels write a sum and its carry as a pair, with the same operands:

```
let d1 = a1 - m1 - b0
let b1 = subb_u64(a1, m1, b0)
```

- **Fusion** (`carry_pair` in `codegen/mod.rs`, `sum_and_carry` in `expr.rs`). The pair is
  lowered as one `adc`/`sbb` (`add`/`sub` when the carry in is 0). It leaves the sum in `%rax`
  and the carry in a temporary that the `addc`/`subb` statement then reads. The carry in must be
  0, 1 or a local bound by `addc_u64`/`subb_u64` in the same block, because adding it must
  equal adding the flag. Locals share one slot per name, so a binding in a nested block (run or
  not, once or per iteration) clears that knowledge in the outer block.
- **Flag hand-off** (`carry_flag_handoffs` in `regalloc.rs`). Take `setc R8; movzbq R8, R`
  followed by `negq` of a copy of `R` before the next `adc`/`sbb`, with only flag-preserving
  moves in between and no label. The carry is still in CF there, so the `neg` goes, and the
  materialised copies die and go with it. The allocator models no flags, so this rule checks
  every instruction in the window itself.

A 4-limb modular add is now `add, adc, adc, adc` into the masked subtraction's
`sub, sbb, sbb, sbb`, with one `setc` for the final carry. Before, it used about 8 instructions
per limb.

## Tests

Each change came with a failing test first (`compiler/src/codegen/regalloc_tests.rs`). The
tests check behaviour by compiling and running Sond programs (wraparound, borrow propagation
across limbs, a carry in that is not 0/1 and must not be fused, a nested binding that shadows a
carry local), and check shape on the peephole's input/output text. A few existing tests asserted
an exact register (`%rcx`, `%rax`) where the allocator now chooses one. They were relaxed to the
instruction shape.

## Results

Measured on a pre-Haswell x86-64 machine, 7 interleaved rounds, the previous compiler against the new one,
the crypto benches of a TLS stack written in Sond and the non-crypto benches; Go 1.25 with x/crypto v0.31.0
on the same host in the same run. Minimum ns per operation. The step-1 run was taken on a loaded
host and its old/new ratios are the meaningful part.

| benchmark | old | step 1 | step 2 | step 3 | final | Go | final vs old | Go / final |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| X25519 scalar mult | 364359 | 379304 | 236948 | 232764 | 211104 | 152612 | 1.73x | 0.72 |
| SHA-256 1 KiB | 46740 | 68855 | 16388 | 15490 | 14485 | 19282 | 3.23x | **1.33** |
| ChaCha20 1 KiB | 14186 | 13760 | 9056 | 9077 | 6555 | 5132 | 2.16x | 0.78 |
| Poly1305 1 KiB | 4525 | 5374 | 3350 | 3330 | 3220 | 987 | 1.41x | 0.31 |
| Keccak-f[1600] | 2813 | 2802 | 2257 | 2203 | 2148 | 1077 | 1.31x | 0.50 |
| ML-KEM-768 KeyGen | 232322 | 215735 | 146480 | 143475 | 140472 | 167045 | 1.65x | **1.19** |
| ML-KEM-768 Encaps | 252070 | 233284 | 157216 | 155855 | 151805 | 253389 | 1.66x | **1.67** |
| ML-KEM-768 Decaps | 310342 | 282705 | 189485 | 187462 | 182697 | 241736 | 1.70x | **1.32** |
| ECDSA P-256 verify | 1279416 | 1220470 | 928058 | 676589 | 653482 | 236944 | 1.96x | 0.36 |
| ECDSA P-384 verify | 3756996 | 3773494 | 2655349 | 1912563 | 1860412 | 2438782 | 2.02x | **1.31** |
| ECDSA P-256 sign | 2930101 | 2807669 | 2073602 | 1507430 | 1437441 | 132627 | 2.04x | 0.09 |
| json_parse x200 | 2561926 | 2613391 | 2394472 | 2364244 | 2327561 | | 1.10x | |
| luhn x20000 | 13547997 | 14736921 | 12631794 | 13024578 | 12569722 | | 1.08x | |

"final" is step 3 plus store forwarding, slot forwarding, the commutation variants and dead slot
stores. Go / final above 1 means Sond is faster. Where Go is ahead, Go runs amd64 assembly for
SHA-3, P-256, the X25519 field and Poly1305; ChaCha20 is the one kernel where both run compiled
source. Keccak's spills are structural: the benchmarked Keccak computes all 25 `b` lanes before chi, about 30
values live against 12 registers.

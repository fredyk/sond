# SIMD vector types: design, lowering and measurements

Sond has fixed-width vector values for data-parallel kernels: the ChaCha20 rows of several
blocks at once, several SHA-256 messages in lockstep (multi-buffer), the lanes of an NTT. A
vector is a value, like an `i64`. It lives in a register, it is never addressable, and every
operation on it is one instruction or a short sequence with no branch and no data-dependent
memory access, so code written with vectors is constant-time by construction.

The language reference is in `docs/implemented-language-surface.md` (the compact entry in the
Sond.md region and the full reference after it). This page covers why it is shaped this way, how
each ISA lowers it, and what it measures.

## Types

| width   | types                                     | where                               |
|---------|-------------------------------------------|-------------------------------------|
| 128-bit | `u8x16 u16x8 i16x8 u32x4 u64x2`           | everywhere: SSE4.2 on x86-64, NEON on AArch64 |
| 256-bit | `u8x32 u16x16 i16x16 u32x8 u64x4`         | x86-64 AVX2, only inside `#[target_feature(avx2)]` functions |

The lane type decides the operation, as with scalars: `>>` is arithmetic on `i16x8` and logical
on the unsigned types, `vcmpgt` compares signed or unsigned lanes, `vmulhi` is `pmulhw` or
`pmulhuw`. `as` between two vector types of the same width reinterprets the bits.

## Why the surface is this one

- **Only operations every target does in one or two instructions.** `*` exists for 16- and
  32-bit lanes and not for 64-bit ones (no SSE/AVX2 instruction). The 32x32->64 product is
  `vmul_even` (`pmuludq`, `umull`), the product Poly1305 and ML-KEM need. `vmulhi` exists for
  16-bit lanes (the Montgomery/Barrett step of the NTT). Shifts of 8-bit lanes do not exist.
- **Lane indexes, shuffle patterns, shift and rotate counts in immediates are literals.** A
  shuffle pattern is a compile-time list, so it is a `pshufd`, a `pshufb` from a rodata constant,
  or a `tbl`. A variable lane index would be a memory round trip, and a data-dependent one a
  timing leak.
- **AVX2 shuffles work within 128-bit halves**, and the frontend says so: a `vshuffle` on a
  256-bit vector that moves a 16- or 8-bit lane across the halves is a compile error that names
  `vperm128`. The language does not hide a slow cross-lane emulation.
- **Loads and stores go through typed views with proven bounds.** `u32x4_load(w, i)` reads the
  16 bytes from element `i` of the view `w`. The bounds checker proves both the first and the
  last element of the access, as it proves `w[i]` and `w[i + 3]`. Raw `peek`/`poke` do not take
  vectors.
- **AVX2 is chosen per function and checked per call.** A `#[target_feature(avx2)]` function, or
  any function under `--target-feature=avx2`, may use the 256-bit types. A call to it from a
  function without the feature must sit inside `if cpu_has_avx2() { .. }` (the builtin reads
  CPUID leaf 7 and XGETBV, so it answers 0 when the OS does not save the YMM state). One binary
  then runs on an SSE4.2-only machine (SSE4.2 and AVX, no AVX2) and uses AVX2 where it exists.
- **Vectors cross calls in registers**: up to 8 vector parameters in xmm0..7/ymm0..7 (v0..v7 on
  AArch64), the result in xmm0/ymm0/v0. A function with a vector in its signature takes at most 6
  integer parameters (the System V integer registers).

## Lowering per ISA

### x86-64, SSE (the default)

Every function without the feature is legacy SSE up to SSE4.2 (no VEX), so it runs on any
x86-64 from Nehalem on.

| operation | instructions |
|---|---|
| `+ - & \| ^` | `padd{b,w,d,q}` `psub*` `pand` `por` `pxor` |
| `*` | `pmullw` (16-bit), `pmulld` (32-bit) |
| `~x`, `-x` | `pxor` with all-ones / `psub` from zero |
| `vandnot(a, b)` | `pandn` |
| `<< >> >>>` | `psll*`/`psrl*`/`psra*` by an immediate; a variable count goes through `movq` to an xmm count |
| `vrotl`/`vrotr` | half-lane rotation: `pshufd`/`pshuflw`; a multiple of 8 bits: one `pshufb` with a rodata mask; otherwise `psll` + `psrl` + `por` |
| `vshuffle` | `pshufd` (32-bit lanes), `pshuflw`+`pshufhw`, or `pshufb` with a rodata mask |
| `vunpacklo/hi` | `punpck{l,h}{bw,wd,dq,qdq}` |
| `valignr` | `palignr` |
| `vmulhi` | `pmulhw` / `pmulhuw` |
| `vmul_even` | `pmuludq` |
| `vcmpeq` | `pcmpeq*` |
| `vcmpgt` | `pcmpgt*` (`pcmpgtq` for 64-bit); unsigned lanes XOR both sides with the sign bit first |
| `vselect(m, a, b)` | `pand` + `pandn` + `por` |
| `vlane`/`vwith_lane` | `pextr{b,w,d,q}` / `pinsr*` |
| `T_splat(x)` | `movd`/`movq` + `pshufd` (`pshuflw` first for 16-bit, `pshufb` with zero for 8-bit) |
| `T(..)` | `pinsr*` lane by lane |
| load / store | `movdqu` |
| constants | 16-byte-aligned rodata, read with `movdqa` |

### x86-64, AVX2 (`#[target_feature(avx2)]`)

The same table with the three-operand VEX forms (`vpaddd`, `vpshufb`, ...), so no copy is needed
to keep a source. In addition:
- `T_splat(x)`: `vmovd` + `vpbroadcast{b,w,d,q}`. Shuffles of 64-bit lanes: `vpermq`.
- `vperm128(a, b, i, j)`: `vperm2i128`. `vlo128`/`vhi128`: the xmm view / `vextracti128`.
  `vcombine(lo, hi)`: `vinserti128`.
- A 256-bit `vwith_lane` takes out the half, inserts the lane and puts the half back.
- **`vzeroupper`** runs before the function returns and before every call it makes, so no
  SSE code ever pays the AVX-SSE transition penalty.
- Within an avx2 function every 128-bit operation is also VEX-encoded. Mixing would stall.

### AArch64, NEON (128-bit types)

| operation | instructions |
|---|---|
| `+ - * & \| ^` | `add` `sub` `mul` `and` `orr` `eor` |
| `~x`, `-x`, `vandnot` | `mvn`, `neg`, `bic` |
| shifts | `shl`/`ushr`/`sshr` by an immediate; a variable count: `dup` + `neg` + `ushl`/`sshl` |
| `vrotl`/`vrotr` | half-lane rotation: `rev16`/`rev32`/`rev64`; otherwise `shl` + `sri` |
| `vshuffle` | `tbl` with a byte-index constant |
| `vunpacklo/hi` | `zip1`/`zip2` |
| `valignr` | `ext` |
| `vmulhi` | `smull`/`umull` + `smull2`/`umull2` + `uzp2` |
| `vmul_even` | `xtn` + `xtn` + `umull` |
| `vcmpeq`/`vcmpgt` | `cmeq`, `cmgt` (signed), `cmhi` (unsigned) |
| `vselect` | `bsl` |
| `vlane`/`vwith_lane`/splat | `umov`/`smov`, `mov v.T[k], w`, `dup` |
| load / store | `ldr q` / `str q` |
| constants | `adrp` + `ldr q` from 16-byte-aligned rodata |

The AArch64 backend is a stack machine with `q0` as the vector accumulator. Vector locals live
in 16-byte frame slots. An avx2 function compiles to a `brk` stub and `cpu_has_avx2()` is 0, so
the same source runs its SSE path on AArch64.

## Register allocation

Each vector value is a fresh virtual register. After the integer allocator and the peephole pass,
`codegen/vecalloc.rs` colours them with Chaitin-Briggs on 16 registers. If anything spills, it
colours again on 14 and keeps xmm14/xmm15 as the scratch pair. The spill heuristic and the
rewrite were tuned on the ChaCha20 and SHA-256 kernels:

- **A value live across at most two instructions is never a spill candidate.** Spilling it frees
  no register (its reload would sit where it is used), and the naive choice spilled exactly
  these: the `psll`/`psrl` halves of every rotate. This rule halves the slot traffic of the AVX2
  ChaCha20 kernel (194 to 94 frame accesses). Without it the AVX2 SHA-256 kernel falls from about
  1300 to about 800 MB/s.
- **A spilled source operand is read in place** (`vpaddd -96(%rbp), %ymm3, %ymm3`). This saves
  about 4 % of the instructions of both kernels. A shift by an immediate is excluded: its memory
  form exists only as AVX-512 (EVEX), and assembling it would fault on an AVX2 machine.
  Legacy SSE needs 16-byte-aligned memory operands, which the frame provides.
- **A value just stored is read from its register by the next instruction**, not reloaded from
  the slot. A value still in the coloured register of the copy that stored it is never written
  there, because that register still holds the copy's source.
- Spill slots are 16- or 32-byte aligned below the frame.

## Benchmarks

`benches/simd/` holds the kernels and a Go baseline. `benches/simd/run.sh` builds them, runs
ROUNDS interleaved rounds (each round runs every program once, so a slow moment of the machine
hits every variant alike) and prints the median MB/s. Every Sond variant checks its own output first: the RFC 8439 keystream and the
SHA-256("abc") digest, and every SIMD variant against the scalar one. A mismatch prints `WRONG`
and fails the run.

- **ChaCha20**: 64 KiB of keystream XORed into a buffer. The scalar variant is one block at a
  time; SSE does 4 blocks at once (one `u32x4` per state word, transposed at the end); AVX2 does
  8 (`u32x8`, with `vperm128` in the transpose).
- **SHA-256 multi-buffer**: independent messages hashed in lockstep, 4 per `u32x4` (SSE) or 8 per
  `u32x8` (AVX2), against the scalar one-message compression. This is the shape that pays off in
  a server hashing many messages (signature verification batches, Merkle trees, many TLS
  records). A single SHA-256 stream is sequential, and the SIMD that helps it is SHA-NI, not
  lanes.
- **Go**: `crypto/sha256` (one stream, SHA-NI or AVX2 assembly where available),
  `golang.org/x/crypto/chacha20` and `chacha20poly1305`.

Median MB/s of 7 interleaved rounds:
- **AVX2:** an AVX2 machine (a desktop VM), with Go 1.24.10.
- **SSE:** an SSE4.2-only machine (no AVX2), with Go 1.24.4.

| kernel | machine | Sond scalar | Sond SSE | Sond AVX2 | Go |
|---|---|---:|---:|---:|---:|
| ChaCha20 keystream XOR | AVX2 | 308 | 956 | **2178** | 470 (`x/crypto/chacha20`) |
| ChaCha20 keystream XOR | SSE4.2-only | 87 | **284** | (no AVX2) | 154 |
| SHA-256, multi-buffer aggregate | AVX2 | 141 | 437 | **1235** | 395 (`crypto/sha256`, one stream) |
| SHA-256, multi-buffer aggregate | SSE4.2-only | 43 | **129** | (no AVX2) | 73 |
| reference: Go `chacha20poly1305` seal | AVX2 / SSE4.2-only | | | | 1862 / 240 |

Reading the table:
- **ChaCha20:**
  - The 8-block AVX2 kernel is 7.1x the scalar Sond kernel and 4.6x Go's `x/crypto/chacha20`.
    On amd64 that package has no assembly.
  - On the SSE4.2-only machine, the 4-block SSE kernel is 1.8x Go.
  - Go's `chacha20poly1305` does have SSSE3/AVX2 assembly. Its seal rate, MAC included, is the
    bar a Sond AEAD has to clear: 1862 MB/s on the AVX2 machine against 2178 for the AVX2
    keystream alone.
- **SHA-256:**
  - Multi-buffer AVX2 hashes 8 messages at an aggregate 3.1x Go's single stream.
  - It is the same work only for a caller that has 8 independent messages. One stream gets
    nothing from lanes.
- **Variance:** the AVX2 VM varies by up to 2x between single runs, which is why only
  interleaved medians are reported.

Before the allocator work described above, the same VM measured these first-run figures:

| kernel | scalar | SSE | AVX2 |
|---|---:|---:|---:|
| ChaCha20 | 88 | 496 | 449 |
| SHA-256 multi-buffer | 98 | 337 | 815 |

AVX2 ChaCha20 was slower than SSE because the allocator spilled the rotate temporaries.

## Tests

- `compiler/src/vector_tests.rs`: the frontend. Types, arity, literal arguments, the cross-half
  shuffle error, the AVX2 call guard, the 8-vector/6-integer signature rules, casts and
  comparisons.
- `compiler/src/codegen/vector_tests.rs`: the x86-64 backend. Every operation is checked against
  a lane model in Rust on the edge values of its lane type (0, 1, the sign bit, all-ones, ...),
  in SSE and in AVX2 (on a host without AVX2 the 256-bit tests assemble only). The checks cover:
  - the instruction each operation emits;
  - VEX and `vzeroupper` in avx2 functions;
  - aligned spills, a function with 24 live vectors, and aligned rodata constants;
  - no branch in vector code;
  - the spill quality: no store followed by an immediate reload, no slot written and never
    read, no AVX-512-only form, a ChaCha double round plus a transpose under pressure that
    must give the exact value in SSE and in AVX2.
- `compiler/src/codegen/neon_tests.rs`: the AArch64 backend. The same lane model, run under
  `qemu-aarch64` with `aarch64-linux-gnu-gcc` (in CI,
  `SOND_REQUIRE_AARCH64=1` turns a missing tool into a failure), plus the instruction per
  operation and the v-register calling convention.

## What a TLS stack should port first

1. **ChaCha20 (and the keystream half of ChaCha20-Poly1305).** It is measured and the kernel
   is in `benches/simd/chacha20.snd`:
   - `cc_sse`: 4 blocks of `u32x4` rows, then a transpose.
   - `cc_avx2`: 8 blocks of `u32x8` rows, with `vperm128` in the transpose.
   - Dispatch with `if cpu_has_avx2()`.

   It is 3.1x to 3.3x the scalar kernel with SSE and 7.1x with AVX2. It runs on an SSE4.2-only machine through the SSE path and on
   AArch64 through NEON (u32x4 only).
2. **Multi-buffer SHA-256, where a server hashes many independent messages at once**, from
   `benches/simd/sha256mb.snd` (`sha_sse`, `sha_avx2`). It is 3x (SSE) to 8.8x (AVX2) the scalar
   aggregate rate. It does nothing for a single stream; leave that path scalar.
3. **The ML-KEM NTT** on `i16x8`/`i16x16`, with `vmulhi` for the Montgomery high product and
   `*` for the low one. **HYPOTHESIS (not measured):** the 16-bit lanes give 8/16 butterflies
   per instruction, the same shape as the BoringSSL/aws-lc AVX2 code.
4. **Poly1305** with `vmul_even` (radix 2^26, 4 blocks at a time), and **Keccak** on `u64x2`/`u64x4`.
   **HYPOTHESIS (not measured):** smaller gains. Keccak's 64-bit rotates are shift+shift+or
   (AVX2 has no 64-bit rotate), and Poly1305 needs the carry chain kept in 26-bit limbs.

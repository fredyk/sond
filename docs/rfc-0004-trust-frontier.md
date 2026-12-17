# RFC-0004: The trust frontier

| Field       | Value |
|-------------|-------|
| RFC         | 0004 |
| Status      | Draft (the mechanisms it names are the ones RFC-0007, RFC-0006 and RFC-0025 specify and the compiler implements) |
| Date        | 2026-12-18 |
| Authors     | Jhon Magdalena Vila |
| Motivation  | RFC-0006, 0007, 0024 and 0009 cite a "trust frontier" that no RFC defined |
| Related     | RFC-0006 (packages, hash pins), RFC-0007 (FFI), RFC-0011 (capabilities), RFC-0025 (unsafe files) |

## 1. The idea

Sond verifies what it can see: contracts, bounds, aliasing, effects. Some code it cannot see: a C
library, a system call, a raw address. The **trust frontier** is the line between the two. Inside it
the compiler proves; on the line it checks what it can (types, the declared contract, the declared
capability); beyond it, it trusts, and says where.

## 2. Where the frontier is drawn

A frontier crossing is always written, always local and always findable:

| Crossing | Written as | What the compiler still checks |
|----------|------------|--------------------------------|
| Raw memory | a file declared `unsafe` (RFC-0025) | pointer types, E2501-E2503 everywhere else |
| C or system code | `extern fn name(..) -> T` (RFC-0007) | the signature; optional `requires`/`ensures` on the wrapper; the capability the caller holds |
| Third-party code | a package pinned by hash (RFC-0006) | the bytes match the hash (`sond verify`); its interface matches its `contract` pin; every function in it performs only the effects its `grants { .. }` block in `deps.snd` names, refused at build otherwise |

Anything else is inside the frontier. There is no implicit crossing: a `fn` in a normal file cannot
reach raw memory (E2501), and cannot call an `extern` without the capability its declaration names.

## 3. Rules

1. **The crossing is the audit unit.** `sondc --explain=frontier` lists every `unsafe` file, every
   `extern` with its contract and capability, and every hash-pinned package, so a reviewer reads the
   frontier and not the program.
2. **A wrapper proves its own contract.** The Sond function around an `extern` carries the `requires`
   and `ensures`; callers rely on them, and the wrapper is the only place that trusts the foreign side.
3. **Capabilities do not widen across the frontier.** A package that never declares `Cap[Net]` cannot
   obtain it by calling an `extern` that needs it (RFC-0011).
4. **Interop with the content-addressed world** (npm, Go, C libraries) goes through a package whose
   manifest pins the foreign artifact by hash (RFC-0006 section 3.5): the bytes are fixed, the
   behaviour is trusted, and the wrapper is where it is bounded.
5. **Migration strategy.** A program starts with thin `extern` wrappers over `libc` and the system
   calls, then replaces each with Sond code; the frontier shrinks and the `--explain=frontier`
   list is the progress report.

## 4. What this RFC does not add

No new syntax. It names the three existing mechanisms as one idea, fixes rule 1 as the reporting
contract (`--explain=frontier`, implemented in `compiler/src/explain.rs`: unsafe functions and externs with their contract counts and capability) and rule 3 as the capability rule that RFC-0011
completes.

## 5. Open

- `--explain=frontier` is implemented for `unsafe` files and `extern`s; hash-pinned packages are listed in `deps.snd` and held to their `grants` at build (RFC-0006).
- Capability checking on `extern` calls waits for RFC-0011's `Cap[X]` (one
  arity; effects are names each program declares).

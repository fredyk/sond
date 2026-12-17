# RFC-0026: Pointer dereference, and the end of `peek` / `poke`

> **Amended by RFC-0028:** `int_from_ptr` does not exist. Wherever this text uses it
> (sections 2, 3 and the work order), the address of an allocation comes from
> `heap_alloc_ret_addr` as a `Pointer` with a `.addr` field, and an existing pointer has no
> integer address. `ptr_from_int` stays for fixed hardware addresses.

| Field       | Value |
|-------------|-------|
| RFC         | 0026 |
| Status      | **IMPLEMENTED** on x86_64 (sections 1 to 5 in `compiler/src/deref.rs`: `*p`, `*p = e`, scalar pointees, pointer arithmetic in pointee units, `ptr_of`, `peekN`/`pokeN` removed with E2505, E2506; sections 8 and 9 in `compiler/src/uninit_ptr.rs`, E2509, E2510; the five follow-up rules of section 10; tests `compiler/tests/deref.rs`, `pointer_types.rs`, `free_lists.rs`). Not yet: narrow and unsigned scalar pointees on aarch64, the per-target "fresh memory is zero" declaration (8.2), the exemption of `unsafe` files and FFI from section 9 |
| Date        | 2026-12-18 |
| Authors     | Jhon Magdalena Vila |
| Motivation  | RFC-0025 confines raw memory access to `unsafe` files but leaves it spelled as `peek8(addr + i)` and `poke8(addr + i, v)`: a bare integer plays the part of a pointer, the access width is hidden in the function name and the address arithmetic is done on integers. This RFC makes `peek`/`poke` disappear completely and an unsafe file reads and writes memory with `x = *ptr` and `*ptr = x` (or `*ptr = <literal>`). |
| Related     | RFC-0025 (unsafe files), RFC-0012 (checked arithmetic), the pointer-type pass (`ptrcheck.rs`) |

## 1. Surface

```
unsafe

fn read_word(base: *u8, i: i64) -> i64 {
    let p: *i64 = ptr_from_int(int_from_ptr(base) + i * 8)
    *p
}

fn clear(p: *u8) {
    *p = 0
}
```

| Written | Meaning |
|---------|---------|
| `x = *p`, `let x = *p`, any expression `*p` | load the object `p` points to |
| `*p = e` | store `e` into the object `p` points to |
| `*p = 7` | the same, with a literal that must fit the pointee type |
| `*(p + n)` | load or store `n` elements after `p` (see 3) |

`*p` is a prefix operator with the precedence of the other prefix operators (`-`, `~`, `not`).
Its operand is any expression of a scalar pointer type. A `*` that follows an operand or a
closing bracket is still multiplication, as today.

## 2. Scalar pointer types

`*T` already exists for a struct `T`. It is extended to the scalar pointees

| Type | Access |
|------|--------|
| `*u8`, `*u16`, `*u32` | zero-extended load of 1, 2, 4 bytes; the store keeps the low bits |
| `*i8`, `*i16`, `*i32`, `*i64` | sign-extended load; `*i64` is the machine word |
| `*f32`, `*f64` | floating point load and store (the pointee is a float) |

The width of an access comes from the pointee type, never from a function name.
A `*Struct` is not dereferenced with `*p`: it keeps `p.field` (a whole-struct load or store
through `*p` is refused, because struct values are passed by their address).

The only ways to obtain a scalar pointer are the ones RFC-0025 already allows, and only in an
unsafe file:

- `ptr_from_int(addr)` (the type comes from the context, as today),
- the conversion of a view or slice to its first element, `ptr_of(b)`, which is new and gives a
  `*u8` for `u8[]`/`u8[n]`, `*i64` for `i64[]`, and so on,
- a field or parameter declared with the pointer type.

The reverse, `int_from_ptr(p)`, was proposed here as new and unsafe-only; RFC-0028 withdrew it
(see the amendment at the top): outside `heap_alloc_ret_addr` it is refused with E2508. A bare
integer is still not a pointer.

## 3. Pointer arithmetic

In an unsafe file `p + n`, `n + p` and `p - n` on a scalar pointer are in **units of the pointee**
(`*i64 + 1` is 8 bytes further), as in C and as every typed pointer language does it, and
`p - q` of two pointers of the same type is a number of elements. Arithmetic on an integer that
came from `int_from_ptr` stays in bytes. The result keeps the pointer type. Mixing pointee
types is a type error. In a normal file all of it is still E2502.

## 4. What happens to `peek` / `poke`

They are **removed**, not just refused: no spelling of them is accepted anywhere, in a normal or
an unsafe file. The error for any of the twelve names (`peek8/16/32/64`, `peekf32/f64`,
`poke8/16/32/64`, `pokef32/f64`) becomes **E2505**, whose message gives the replacement
(`*p`, `*p = v`). E2501 stops being used for them (it stays reserved for the same code in a
normal file only until the removal lands, then is retired). Implemented: `forbidden_memory_calls`
in `compiler/src/deref.rs`, test `peek_and_poke_no_longer_exist_even_in_an_unsafe_file`; E2501 now
refuses `*p` and scalar pointer types in a normal file.

The compiler keeps its own internal load/store operations for code generation, under names that
cannot be written in source, so the back ends do not change in this RFC.

## 5. Checks

- a store through a pointer to a type narrower than the value (`*p = 300` for a `*u8`): refused for
  a literal that does not fit (E2506); a non-literal is truncated, as the store always did;
- a load or store through a pointer of type `Unknown` is never refused (the same rule as the
  pointer-type pass: a false refusal is worse than a missed one);
- `*p` where `p` is not a scalar pointer: E2507, naming what it is;
- a dereference in a normal file: E2501, now with the text "dereferencing a pointer is only
  allowed in a file declared `unsafe`";
- the bounds checker does not see through a dereference (it is an unsafe door by definition).

## 6. Order of work

1. This document and the failing tests (parser, ptrcheck, run-time).
2. Lexer/parser: prefix `*`, `*p = e`; AST nodes `Deref(expr)` and an assignment target.
3. `ptrcheck.rs`: scalar pointee types, `ptr_of`, `int_from_ptr`, pointer arithmetic in units of
   the pointee, E2501/E2505/E2506/E2507.
4. Lowering to the internal load/store before code generation; x86-64 first, then aarch64.
5. Migrate every unsafe file off `peek`/`poke` (about 170 files), then delete the builtins and their
   error path.
6. Update RFC-0001, `docs/implemented-language-surface.md` and `Sond.md`.

## 7. Open questions

- Whether `*p` should also be allowed on a `*Struct` for a whole-struct copy.
- Whether `ptr_of` should be spelled as a method, `b.ptr`.
- Volatile semantics: the loads and stores here are plain; MMIO code that needs ordering keeps
  using the existing barrier builtins.

## 8. A pointer declared without a value

`let p: *Point` (or `let mut p: *Point`) with no initializer no longer holds 0. It carries an
implicit `heap_alloc(size_of(Point))`: the bytes are reserved on the heap, **all zero**, and `p`
points at them. `*p` and `p.field` therefore never read the address 0 nor RAM that held something
before. A `*T` that arrives as a parameter or a field is not touched, and `ptr_from_int(0)` is
still how an unsafe file writes a null pointer on purpose.

Open: which heap (the global one or the active arena), who frees it (no collector: the arena, or
the end of the scope), and what a scalar pointer without a value gets (`*i64`: one zeroed
element). Today the parser gives such a `let` the value 0 (`parser/mod.rs`, "no initializer
(0)"), which is what this section replaces.

### 8.1 Zeroing: fresh pages are not written, reused memory is

The zero fill is not paid twice. Memory that has just come from `mmap` is already zero and is
**not** written again; memory that an arena **reuses** (a reset or a recycled block) is zeroed
explicitly before it is handed out, and only the part handed out. Each arena block therefore
carries a clean/dirty mark: clean for a block straight from `mmap`, dirty once it has been
recycled. `heap_alloc` and the implicit allocation of 8 test the mark. Today `heap_alloc`
(`lib/x86_64/linux/heap.snd`) only bumps a pointer through blocks from `mmap` and never reuses
one, so the promise holds by accident; this makes it hold by construction.

### 8.2 What `mmap` promises, and per platform

Checked against the Linux manual (`mmap(2)`: for `MAP_ANONYMOUS` "its contents are initialized to
zero") and the glibc manual. POSIX does not specify `MAP_ANONYMOUS` (only `MAP_FIXED`), and Linux
has `MAP_UNINITIALIZED`, honoured only by a kernel built with `CONFIG_MMAP_ALLOW_UNINITIALIZED`
(embedded systems). So "fresh pages are already zero" is a per-platform fact: each target
declares whether its newly obtained memory is zero (Linux hosted: yes). A target that does not
declare it gets the explicit zero fill. Darwin, Windows, UEFI and bare metal are not verified.

## 9. A pointer must be justified

A `*T` declaration is refused unless the compiler can show the value must live beyond the current
frame: it is returned, stored in a field or global, or handed to `spawn`/`par` or a channel. Size is
not a reason: when a frame does not fit, the compiler moves some values to the heap itself,
so the author never writes `*T` for that. A value that stays in the frame and fits there is declared as a value
(`let p: Point`). The error names that alternative. This reuses the escape analysis behind the
"return hands out the stack view" check, which is too conservative today and must be sharpened so
it does not refuse legitimate code. Open: whether it also applies to `*T` parameters (today the way
to mutate a struct), the size limit for "fits on the stack", and whether `unsafe` files and FFI
are exempt.

### 9.1 Sections 8 and 9 compose

They are two steps in a fixed order, not two rules about the same thing. Section 9 is the **gate**: it
decides whether a `*T` may be declared at all. Section 8 is what the declaration **means** once it
has passed the gate. `let p: *Point` with no value is therefore legal only when `p` escapes the
current frame, and then it holds the zeroed heap allocation of section 8. A `*Point` that never
leaves the frame and fits in it is refused at the declaration, which names `let p: Point`.

The proof comes from the **use** of the pointer, by escape analysis, not from a mark written at the
declaration. `p` escapes when, on any path, it is returned,
stored in a field or global, handed to `spawn`/`par`, or sent on a channel. If no path does, the
error is reported at the declaration line.

The error text carries a second sentence, because the analysis sees the function as written so far and a
pointer that escapes later in code not yet written looks, for now, like one that does not:

```
E2509: `p` is declared as a pointer (`*Point`) but never leaves this function, and it fits on the
stack. Declare it as a value instead: `let p: Point`.
If you have not finished implementing this function yet, ignore this error until you complete it.
```

## Implementation state (sections 8 and 9)

Implemented in `compiler/src/uninit_ptr.rs`: `let p: *Point` with no value is checked against the
use of `p` (returned, stored through a field, an index or a dereference, handed to `spawn`/`par`,
or sent on a channel) and, when it escapes, holds `heap_alloc(size) as *Point`, which is zeroed
because the heap hands out fresh `mmap` pages (section 8.1). A `*T` that never escapes is E2509 with
the second sentence of section 9.1. Tests: `compiler/tests/deref.rs`. A fixed view whose frame exceeds 64 KiB is moved to the heap by the compiler (`spill.rs`, largest first) keeping its literal length. A scalar pointer without a value (`*i64`, `*u8`, ...) points at one zeroed element. Still open: the clean/dirty
mark for recycled arena blocks (8.1), the arena or scope that
frees the allocation, the spill of frames that do not fit, `*T` parameters under section 9, and
the exemption of `unsafe` files.

## 10. Follow-up rules

1. **Who frees what a pointer without a value reserves**: an explicit
   `free`, checked by the compiler as a linear resource (RFC-0013 step 1). The allocation behind
   `let p: *Point` becomes a linear value that must be freed exactly once on every path, or handed to
   something that owns it (returned, stored, sent). IMPLEMENTED (`compiler/src/free.rs`, tests in
   `compiler/tests/free_lists.rs`): a leak is E2511, a second free or a free of what was handed on is
   E2512, a use after the free is E2513, and a `free` whose pointee is not declared is E2514. Passing
   the pointer to a parameter that keeps it (stores, returns, sends or frees it, or passes it on to
   one that does) is a hand-over, and also satisfies the section 9 gate. A pointer from an explicit
   `heap_alloc`, a parameter or a field may be freed and is not counted. No code of `lib/` or
   `examples/` wrote the implicit form by hand; it arises from generics, where `let z: T` with `T`
   a `*S` becomes one (`generics.rs`). `vec_get` and `hashmap_get` return their `z`; `vec_pop`
   declared it before testing for an empty vec and so leaked it on every other path, and now
   declares it on the empty path only (`lib/x86_64/linux/vec.snd`).
2. **The clean/dirty mark of arena blocks**: an arena can be reset and
   reused. A block straight from `mmap` is clean; a reset marks it dirty, and `heap_alloc` zeroes the
   part it hands out from a dirty block. IMPLEMENTED as `heap_mark()` and `heap_release(m)` in
   `lib/x86_64/linux/heap.snd`: the release returns the bump pointer to the mark and zeroes the bytes
   handed out since, so the zero fill is paid once, at the release and only for the part used, and what
   `heap_alloc` hands out next is zero as it is from `mmap`. No flag is stored: nothing dirty is ever
   left. If the arena grew into a new block after the mark, the release leaves it as it is.
3. **`*T` parameters**: the section 9 rule applies to every `*T`
   parameter. It is kept only when the function writes through it, stores it, returns it, sends it, or
   hands it to a callee that does; a parameter that is only read is taken by value (`p: T`). E2510.
   IMPLEMENTED (`compiler/src/uninit_ptr.rs::check_params`, `compiler/tests/deref.rs`). Two
   exemptions follow from the language: the implicit `self` of a method (the author wrote no type to
   change), and a struct whose methods take `self: *S` (a pointer type by its declaration, with no
   value form). Passing a pointer where a value is read, and a value where a pointer is written, was
   already accepted, and generic inference now sees through both (`generics.rs`). More than 400
   parameters of `lib/` and `examples/` were migrated by running the compiler over the tree and
   rewriting what it reported until it reported nothing.
4. **peekf / pokef and floats on aarch64**: build float support in
   the aarch64 backend (d0 to d31, arithmetic, conversions, `f32`/`f64` views, the ABI).
   IMPLEMENTED (`compiler/src/codegen/aarch64_float.rs`): `f64` and `f32` locals, parameters and
   results (AAPCS64, `d0..d7` / `s0..s7`), `+ - * /` (`f32` in single precision), comparisons,
   unary minus, `as` between integers and floats, `f64` module constants, `f64[n]`/`f32[n]` views,
   `peekf32/64`, `pokef32/64`, and therefore `*p` / `*p = v` on `*f32` / `*f64`. Tests:
   `compiler/src/codegen/aarch64.rs` (text and run under qemu) and
   `compiler/tests/aarch64_float_parity.rs` (same answers as x86-64). Since then: `%` on a float is
   C's `fmod` (exact, sign of the dividend; held to glibc's `fmod` under qemu), arguments past the
   registers of their class go on the stack in AAPCS64 order (integers, floats and vectors mixed),
   and floats share `v0..v7` with vectors. Still a `todo!()`: narrow and unsigned scalars and
   `u64` views.
5. **Free lists by size**. IMPLEMENTED in
   `lib/x86_64/linux/heap.snd`. `free(p)` becomes `heap_free(p as *FreeBlock, size_of(T))`: the size
   is the size of the type the pointer points at, known at the free, so a block carries **no
   header**; while it waits, its first word links it to the next one. Size classes: up to 256 bytes a
   request rounds up to a multiple of 16, past it to a power of two, up to 2 MiB (29 classes); every
   request of a class takes the whole class from the bump pointer, so any block of a list serves any
   request of its class. A request past 2 MiB has no class: it is bumped rounded to 8, and a free of
   it keeps nothing. `heap_alloc` takes the last block freed in its class and zeroes it word by word
   before handing it out (section 8.1: reused memory is zeroed explicitly), and only then advances
   the bump pointer. The lists are per thread: the arena control block grew from 24 to 256 bytes
   (`next`, `end`, `total` and 29 list heads), the static `sond_arena_tcb` for the main thread and
   the top 256 bytes of each spawned thread's stack mapping (`ARENA_TCB_BYTES` in
   `compiler/src/codegen/mod.rs`, also the aarch64 `.bss` reservation). `heap_used()` measures the
   bump pointer's advance: a reused block does not count twice and a free does not lower it.
   `heap_release(m)` that takes memory back **empties every list**: a list may hold blocks past the
   mark, and handing one out after the release would give the same bytes twice; blocks freed before
   the mark are dropped with them and stay unused until the arena is released further back or the
   thread exits. Size of `free` for a pointer from an explicit `heap_alloc(n) as *T`: `size_of(T)`,
   so `n` should be `size_of(T)` (or any size of the same class).

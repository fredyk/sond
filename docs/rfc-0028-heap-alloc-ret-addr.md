# RFC-0028: the address of a pointer is learnt when it is allocated (`heap_alloc_ret_addr`)

Status: IMPLEMENTED (`let p, at = heap_alloc_ret_addr(n)` with zeroed memory, in `lib/x86_64/linux/heap.snd`, `heap_test.snd`. `at` is a `Pointer` (section 7), a built-in struct `{ addr: i64 }` injected before the checks (`desugar::inject_pointer_struct`); `*at` is E2507 and an operator on it is refused, both naming `.addr` (`compiler/src/ptrcheck.rs`). The typed destination `let p: *Point, at = ...` is read by the parser. `int_from_ptr` is refused with E2508 in every function, the allocator included: `heap_alloc_ret_addr` hands out the address its own bookkeeping holds (`heap_take`). `pic16` builds refuse `heap_alloc_ret_addr` by name (`compiler/src/main.rs`); `--freestanding` keeps it. Tests in `compiler/tests/pointer_types.rs`.) `int_from_ptr` is removed. `let p, addr = heap_alloc_ret_addr(<n>)` is, for now, the only way to know the address of a pointer, and it is obtained when the memory is allocated. There is no `&p` operator, and none is planned unless users ask for it explicitly.

## 1. Rule

```
let p, addr = heap_alloc_ret_addr(64)
```

- `heap_alloc_ret_addr(n)` allocates `n` bytes on the heap, zeroed (RFC-0026 section 8), and
  returns **two values** (RFC-0027): the pointer `p` and its address, of the type `Pointer` (section 7); `p, at = ...` then `at.addr` is the integer.
- It is the **only** way, for now, to obtain the integer address of a pointer. The address is
  taken at the moment of allocation. There is no `&p` operator, and none is planned unless the
  community asks for it explicitly.
- The pointer's type comes from the destination: `let p: *Point, addr = heap_alloc_ret_addr(size_of(Point))`
  or `let p: *u8, addr = ...`; with no annotation `p` is `u8[]`-like bytes of length `n`
  (the same result `heap_alloc(n)` has today), and the address is the first byte.

## 2. What this removes

- `int_from_ptr(p)`: once every address comes from the allocation, the bridge from an existing
  pointer to an integer has no use and goes away (E2508 names the replacement). A pointer that
  arrived by parameter has no address available, by design: the callee works through `p`, not
  through its number.
- The reverse bridge `ptr_from_int(addr)` stays for what really is an address: MMIO, a fixed
  hardware address, an ABI boundary, in an `unsafe` file (RFC-0025).

## 3. Why

Addresses as integers are the door through which provenance is lost (`p + n` computed as an
integer, compared, stored, and turned back into a pointer). Handing the address out only at the
allocation, together with the pointer it names, keeps the pair together: the author asked for
the address knowing which allocation it belongs to, and nothing can compute an address for a
pointer they were merely given.

## 4. Interactions

- **Arenas**: `heap_alloc_ret_addr` inside an arena block is memory of that arena; the usual
  escape rule applies to `p`. The `addr` integer carries no memory and is free to leave.
- **Races (RFC-0010)**: the pointer follows the usual ownership rules; the integer is a number.
- **`unsafe` files**: allowed everywhere (it is not unsafe itself); only what a person does with
  the address afterwards (`ptr_from_int`) needs `unsafe`.
- **Zeroing**: same promise as `heap_alloc`: fresh `mmap` pages are not written again, reused
  arena memory is cleared.
- **Replaces** the implicit `heap_alloc(size)` that RFC-0026 section 8 gives a `let p: *T` with no
  value: that form keeps working and is exactly `let p, _ = heap_alloc_ret_addr(size_of(T))`.

## 5. Implementation order

1. Depends on RFC-0027 (two results). Test first: `let p, addr = heap_alloc_ret_addr(16)`; `addr`
   is nonzero and a store through `p` is visible at `addr` through `ptr_from_int(addr)` in an
   `unsafe` file.
2. Builtin in `lib/x86_64/linux/heap.snd` (and the other targets' heap) returning `(u8[], Pointer)`.
3. Typed destination: `*T` and `T[n]` pointers, size from `n` or `size_of`.
4. Remove `int_from_ptr` (E2508) after migrating its uses; no `&p` operator is added.
5. Docs.

## 6. Open

- The address is a type of its own, `Pointer`, with an `.addr` field; the second value is NOT a bare `i64`. See section 7.
- Targets without a heap: `heap_alloc_ret_addr` is refused there by name. That is `pic16`; a
  `--freestanding` build is a static Linux binary without libc and runs `heap.snd` on its system
  calls, so it keeps the allocator.

## 7. The address is a `Pointer`

The second result has its own type, `Pointer`, with one field, `.addr: i64`:

```
let p, at = heap_alloc_ret_addr(64)    // at: Pointer
let n: i64 = at.addr                    // the integer address
```

- `Pointer` is a plain value type (one word), not a pointer: it cannot be dereferenced and
  `*where` is refused (E2507). It exists so that an address is a thing with a name, not a number
  that arithmetic can wander off with.
- Arithmetic on a `Pointer` is refused; only `.addr` yields an integer, and what a person does with
  that integer (`ptr_from_int(at.addr + 8)` in an `unsafe` file) is theirs.
- `Pointer` is a built-in struct injected like `Slice` (`desugar::inject_builtin_structs`), so it
  needs no new machinery in the back ends: a struct of one word.
- The binding may be named `addr` (read `addr.addr`); the examples use `at` to keep that
  readable.

## 8. Implementation state

The address is a `Pointer` with `.addr`. Built: `heap_alloc_ret_addr(n)` in
`lib/x86_64/linux/heap.snd` returning the zeroed buffer and the address, `at.addr` reads the integer,
and `heap_test.snd` covers it. Today the second value is a word that the parser reads through `.addr`
(`let p, at = heap_alloc_ret_addr(..)`; `at.addr` is `at`), so the compiler does not yet refuse
arithmetic on `at` or `*at` (E2507) and `Pointer` is not a type of its own in the type checker.
Also open: the typed destination `let p: *Point, at = ...`, the E2508 removal of `int_from_ptr`
(73 call sites in the library and examples; done since, see the next section), and the refusal on
targets without a heap.

### Implementation state

`int_from_ptr` is refused everywhere except inside `heap_alloc_ret_addr`, the one function that hands an
address back (E2508). Pointers in containers: a container of pointers keeps the
pointers (`Vec<*T>`; a slice of pointers is a slice of words, the element a word the compiler never lets the
program read as a number), so nothing needs the number. The library is free of the call: ledger blocks,
the lexer token stream (`Toks`: words plus a vector of texts), the postgres TLS sessions (a table, the
connection holds the slot), the DNS name buffer and the replicated runtime (`rep_read`/`rep_write` take `u8[]`).
`heap_alloc_ret_addr` no longer calls the builtin either: it and `heap_alloc` share `heap_take`, which
returns the address from the allocator's own bookkeeping (a free-list link or the bump pointer), so
E2508 now holds in every function, whatever its name. The codegen builtin stays as the intrinsic.

### `Pointer` as a type of its own

`Pointer` is a built-in struct `{ addr: i64 }`, injected at the start of the shared pipeline into every
program that names it (a signature, a field, or the allocator itself), so the pointer pass sees it as
a struct of its own: `*at` is E2507 and an operator with a `Pointer` on either side is refused, both
naming `.addr`. A `let` with several targets bound to `heap_alloc_ret_addr` types the second one as
`Pointer` even when the allocator is declared after the caller. `let p: *Point, at = ...` types the
first target by its destination (the bytes become a `*Point`). A `pic16` build that calls
`heap_alloc_ret_addr` is refused by name: the target has no heap. A `--freestanding` build keeps it. The refusal of an operator
on a `Pointer` has no error code of its own; this RFC does not assign one.

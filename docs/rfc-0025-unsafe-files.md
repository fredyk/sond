# RFC-0025: Unsafe files

| Field       | Value |
|-------------|-------|
| RFC         | 0025 |
| Status      | **IMPLEMENTED** (declaration, refusals E2501-E2504, the standard library and examples migrated). "File and block" (§6): **IMPLEMENTED** (`unsafe { .. }` blocks of at most 20 lines, E2515-E2518, `lib/` and `examples/` migrated; the block is also an expression where a value is expected, and a scope of its own in both forms). |
| Date        | 2026-12-17 |
| Authors     | Jhon Magdalena Vila |
| Motivation  | Typed pointers (`*T`), views (`T[n]`), slices (`T[]`) and descriptors (`fd`) exist, but nothing stops ordinary code from walking past them with `peek`/`poke`, address arithmetic or a hand-made `syscall`. The raw forms stay, for the code that really talks to the machine, and that code says so. |
| Related     | RFC-0001 (grammar), RFC-0012 (checked arithmetic), RFC-0013 (dynamic memory), the pointer-type pass (`ptrcheck.rs`) |

## 1. Rule

In a **normal file**:

| Written | Refused with |
|---------|--------------|
| `*p`, `*p = v`, and a scalar pointer type `*u8`, `*i64`, ... (RFC-0026) | **E2501**: use `b[i]` / `b[lo:hi]` on a `u8[]` or `T[n]`, `p.field` through a `*Struct`, `read`/`write` on an `fd` |
| `a + n`, `n + a`, `a - n`, `a - b` where `a` is a pointer, a view, a slice, a fixed array, a `string` or `s.utf8` | **E2502**: take a sub-view `b[lo:hi]`, index it, or reach a field |
| `ptr_from_int`, `asm`, `syscall` | **E2503**: call the typed wrapper of the standard library, or move the code into an unsafe file |

In a file declared **`unsafe`** all of them are allowed **inside an `unsafe { .. }` block** (§6),
under the same pointer-type rules as before (a bare integer is still not a pointer; `ptr_from_int`
is still the only way to make one). The memory builtins `peekN` / `pokeN` no longer exist
anywhere (RFC-0026, E2505, in every file, normal or `unsafe`: `forbidden_memory_calls` in
`compiler/src/deref.rs`, called from `compiler/src/main.rs` on the text a person wrote); `*p` and
`*p = v` replace them, and they are raw operations like the rest of the table.

The rule is decided per function body and per global initializer, by the file it is written in.
A type the compiler cannot see (`Unknown`) is never refused: a false refusal is worse than a
missed one, as in the pointer-type pass.

## 2. Declaration

```
// Raw syscall wrappers: the boundary every typed API in this directory stands on.
unsafe

fn sys_getpid() -> i64 {
    unsafe { syscall(39) }
}
```

- The line `unsafe` (or `unsafe;`), alone on its line, as the **first item of the file**: only
  blank lines and `//` comments may come before it. After any other line it is refused with
  **E2504**, and so is a second one or one that shares its line with code.
- `unsafe` is a contextual keyword, like `feature`: it is not reserved anywhere else.

*Chosen over* an attribute (`#![unsafe]`): Sond has no inner attributes, and `#[...]` already
means "applies to the next item". *Chosen over* a per-function `unsafe fn`: the unit a reviewer
opens is the file. A whole file that is low level is easier to see,
grep (`grep -rlx unsafe lib`) and keep small than a scattering of marked functions. `unsafe fn`
is refused (**E2518**) with a message that points at the file declaration and the block form.

## 3. Scope: it does not spread

`include` splices files into one program, but the declaration belongs to the file:

- a normal file that includes an unsafe one stays normal. It may **call** the unsafe file's
  functions (that is the point of a wrapper) but may not write raw forms itself;
- an unsafe file does not lend its permission to the files it includes.

The include resolver takes the declaration line out of the spliced text and records, per spliced
line, whether its file is unsafe. The parser marks every function and global starting on such a
line (`Function::is_unsafe`, `Global::is_unsafe`). The compilation cache key includes these marks,
so removing a declaration is never served a binary built while the file was unsafe.

## 4. What the compiler writes itself

- The `sond test` harness is compiler output (`is_harness`) and is exempt.
- The debug agent and the replicated-mode runtime, appended after resolution, are unsafe by
  construction: they are the runtime layer.
- The fork lowering keeps the captured descriptors with a typed store (`keep[j] = v`) in the
  author's function, and its helpers (`__fork_*`) are parsed as an unsafe text.

## 5. Migration

Every file of `lib/`, `examples/` and `tests/` that used a raw form was either ported to typed
code or declared `unsafe` when it is genuinely low level: syscall wrappers, allocators, device
drivers (MMIO, port I/O, `asm`), kernel and UEFI code, the PIC16 register layer. Files that
were already failing for unrelated reasons were left as they were.

The typed side gained a few small doors so that ordinary code does not need the raw forms:

- `lib/any/text.snd`: `text_view(s)` gives a string literal's bytes as a `u8[]`, `text_byte(s, i)`
  one byte, 0 outside it.
- `lib/x86_64/linux/os.snd`: `os_read`, `os_write`, `os_random`, `os_uname`, `os_monotonic_ms`,
  `os_exit`, each checking the length against the view it is given.
- `env_value(name)` in `env.snd`: a variable's bytes as a view.
- `rep_bytes(n)` in the replicated runtime: a replicated buffer as a `u8[]`.
- A pointer kept as a word in a `*Vec` comes back through a one-function unsafe file
  (`ledger_tx_ref.snd`, `bytes-ref.snd`), so the module that stores it stays normal.

## 6. File and block

The rule is "file and block": a file declares that it contains unsafe code (§2), and inside
such a file the raw operations are allowed only inside an `unsafe { .. }` block. This reconciles
this RFC with RFC-0003 §5.2 (blocks, 20 lines) and RFC-0001 §4.14 (grammar).

```
unsafe

pub fn sys_write(fd: i64, b: u8[]) -> i64 {
    if b.len == 0 { return 0 }
    unsafe { syscall(1, fd, b, b.len) }
}
```

- **The operations** that need the block: `*p` and `*p = v`, pointer arithmetic (§1, E2502),
  `as *T` of a number, `ptr_from_int`, `ptr_of`, `asm` and `syscall`. Naming a scalar pointer
  type (`*u8`, `*i64`) in a parameter, a result or a `let` stays a matter of the file: it is a
  declaration, not an operation.
- **Outside a block** in an unsafe file a raw operation is refused with **E2515**. The message
  names the function and every offending line at once, so one compile shows the whole fix.
- **In a normal file** the block is refused with **E2517** (the declaration comes first), and
  the raw operations keep their refusals E2501-E2503.
- **At most 20 lines** between the braces (**E2516**, with the count): the block holds the raw
  lines, not the function.
- **A scope of its own, in every position.** The block marks lines and, like any other block,
  it is a scope: a name bound inside it ends with it. A later use is refused, and a name of the
  same spelling outside keeps its own value. What the block does to the code around it stays
  done: an assignment to a variable declared before it, a store, a `return`, a `break`. A value
  the code after the block needs is bound to the block's value, or declared before it and
  assigned inside:

  ```
  let pid = unsafe { syscall(39) }      // a block of one expression binds nothing

  let mut st = 0
  unsafe {
      let r = syscall(61, pid, buf, 1, 0)
      st = r
  }
  ```

- **Where a statement starts**, a final expression at the end of the enclosing block stays that
  block's value (`fn f() -> i64 { unsafe { syscall(39) } }`); elsewhere it is a statement whose
  value is dropped. A block that starts a statement is always this statement form (`(unsafe {
  .. }) + 1` when the value is wanted there). Inside an `if` branch, `if c { unsafe { .. } } else
  { .. }`, the block is the branch's final statement, so it is the branch's value.
- **Where a value is expected**, the block is an expression: `let x = unsafe { syscall(39) }`,
  `x = unsafe { .. }`, `return unsafe { .. }`, an argument `f(unsafe { .. })`, an operand
  (`n * 10 + unsafe { .. }`), a condition (`if unsafe { .. } == 0 { .. }`). Its value is the value
  of its final expression (unit without one), and it runs once, where it is written. A block of
  one expression is that expression, so a typed binding takes it as it would take the expression:
  `let v: u8[] = unsafe { ptr_from_int(a, n) }`.
- **The same rules in both forms**: only in a file declared `unsafe` (E2517), at most 20 lines
  (E2516), raw operations outside every block refused (E2515); the block's lines count as block
  lines, and blocks nest. Provisional: E2515 is counted per line rather than per token (`let a =
  syscall(39) + unsafe { 0 }` passes), and the lowering below is open for review.
- **No `unsafe fn`** (**E2518**).
- **A lambda** written inside a block may use raw operations on the block's lines, as the code
  around it may.
- **Module-level initializers** of an unsafe file (`let mut roots: *DerList = ptr_from_int(0)`)
  keep the file's permission: a global is written outside every function and its initializer is
  one expression, so there is no block to put it in.
- **What the compiler writes itself** (§4: the runtime it appends, the fork helpers, a text
  parsed on its own with `unsafe` as its first item) is unsafe as a whole and needs no blocks.

Implementation: the parser records, per function, the first and last line of each block
(`Function::unsafe_blocks`, both forms); the pointer-type pass (`ptrcheck.rs`) accepts a raw
operation of an unsafe-file function only on those lines. A block whose own statements bind a
name (`let`, and the forms built on it) becomes `if true { block } else { block }` once the
lambdas are lifted (`finish_unsafe_values` in `compiler/src/parser/mod.rs`): every later pass
(checks, prover, ownership and linear kinds, both code generators) already treats an `if` and the
scope of its branch, and the arm that never runs is not a coverage point. A block that binds no
name has nothing to keep inside: as a statement its statements are spliced into the enclosing
block, and as a value a block of one expression is that expression. Tests:
`compiler/tests/unsafe_files.rs` (the value forms run on x86-64 and, with an AArch64 toolchain and
qemu, on AArch64).

Migration: every file of `lib/` and `examples/` declared `unsafe` had its raw lines wrapped in
blocks, by a rewrite driven by the compiler's own E2515 lines and repeated until the tree compiled
clean (`tree_compile_check`).
When the statement form became a scope, every block of `lib/` and `examples/` whose names were
used after it was rewritten: each of its `let NAME = E` became `let NAME = unsafe { E }` in place,
and its other statements stayed in blocks, in the same order.

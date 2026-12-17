# Sond: constraints for writing code that COMPILES (read before writing .snd)

Sond is a new language; its syntax is NOT Rust/Go/C even where it looks similar. These are the
mistakes a model makes every time.

**The compiler is the only authority.** This page ages faster than the language does, so before
you conclude that something is impossible, write five lines with a `test` block and run
`sond test f.snd`. Everything below was checked that way; anything that is not listed, check it
yourself rather than assuming.

## What does NOT exist (won't compile)
- **Overloading**: one name = ONE function. Do NOT define `fn f(a)` and `fn f(a, b)`; the compiler
  answers `function 'f' is defined more than once`. Use distinct names.
- **`&x` as "address of x"**: `&` is ONLY bitwise AND, and `&x` is a parse error. There is no
  address-of operator for a variable. For an out-param (e.g. the status of `wait4`): use a local
  array `let st: i64[1]`, pass `st` (it is an address), and read it back with `peek32(st)` / `peek64(st)`.
- **Nested functions**: `fn` inside `fn` is a parse error. `fn` is TOP-LEVEL only; lift helpers out.

## What compiles but bites
- **Returning the address of a LOCAL array**: `let a: i64[3] ... return a` compiles and leaves a
  DANGLING pointer (the stack frame is freed on return). Build buffers/argv in the CALLER and
  pass them by address. The compiler will not catch this one for you.

## What IS there
- Types: the integer types `i8 i16 i32 i64 u8 u16 u32 u64`, `bool`, `f32`/`f64`, `fd`, `Money`, slices (`u8[]`) and `*T` pointers; pick by meaning, see "Which type for what" in docs/implemented-language-surface.md. **Decimals compile, as f64**, so they are not
  exact and must not carry money; keep money in cents, in `i64`.
- **Linear kinds exist** (`linear type Name`, RFC-0013): `File` (io.snd) and `Sock` (net.snd)
  are owned: from `let f: File = fd` on, every path must reach `close_fd(f)` exactly once.
  The errors you will see, and their shapes:
  - ``function `read_config`: `f` is never closed: call `close_fd(f)` on every path; ...
    (bound at line 8)``: a path skips the close (an `if` without `else`, the end of the function).
  - ``... the `return` at line 12 abandons `f` without closing it ...``: an early return.
  - ``... `f` was already consumed at line 9 and is used again at line 10 ... a use-after-close``:
    a second `close_fd(f)` (or any pass to a linear-kind parameter) after the first.
  - ``... `f` is consumed inside a loop at line 10 ...``: the close sits in a loop without a
    `return` right after it, so each turn would close the same descriptor again.
  What still compiles, on purpose: reads and writes borrow the descriptor by value
  (`read_buf(f, ..)` is NOT a use), a raw fd (a pipe, a socket handed across a return or a
  `fork`) is outside the count until it is bound `let x: File = fd`, and binding from a linear
  variable MOVES it (`let g: File = f` spends `f`). The raw open result stays `fd|-errno`:
  a FAILED open has nothing to close, so check the error BEFORE the typed binding, never after.
- **String values exist**: `let s: string = "abc"` is a value and `s.utf8` is the address of its
  bytes. A bare `"..."` literal is already a pointer to NUL-terminated bytes, so it goes straight
  into anything wanting an address (`open`, `execve`). Build one at runtime in a `u8[n]` fixed view
  (`let b: u8[n]`, `b[i] = code`) with a trailing NUL.
- **`pub` exists**: `pub fn` marks what a module exports (and what `--shared` puts in the `.so`).
  Plain `fn` is fine too; `include` gives one flat namespace either way.
- `struct` with `impl` and methods, fixed views `T[n]`, slices `T[]`, and
  `extern fn` declarations (`sondc --emit-header` writes a module's public interface as those).
- `let x = ...` (immutable), `let mut i = ...` (reassignable), `let mut n: i64` (= 0).
  **Parameters ARE reassignable inside the body**: `fn h(a: i64) -> i64 { a = a + 1  a }` compiles
  and returns 2 for 1. The caller's value is untouched, since everything is passed by value.
- `let a[N]` stack array; `a[i]` reads/writes word i; `a` (no index) is the base ADDRESS. It takes
  `let mut` without complaint, and does not need it: the name is already an address.
  For bytes, a `u8[n]` fixed view (`let b: u8[n]`, `b[i] = v`); for dwords, `u32[n]`; for
  records, a `struct`.
- **⛔ `peek*`/`poke*` only for real low-level pointer access** (device memory, a syscall
  out-param, an ABI layout, FFI). They take a pointer, an array, a fixed view or a slice; an
  integer is a compile error. Never for your own buffers, strings or records: the bounds
  prover cannot see through them, so the error they allow is silent memory corruption.
  Use `T[]` slices, `T[n]` fixed views and `struct`s, which the compiler proves index by index.
- Module-level globals: `let NAME = <const>` (constant integer). E.g. `let SYS_read = 0`.
- Control: `if/else` (also an expression), `for cond { }` (while), `for i in 0..n`, the three-part
  `for`, `for { break/continue }`, `return`.
- Builtins: `print("lit")`, `print_int(n)`, `write(fd, "lit")`, `peek*/poke*`, `outb/inb`,
  and **`syscall(num, a1..a6) -> i64`** (Linux x86-64 ABI). The numbers live in `lib/x86_64/linux/syscall-nums.snd`.
- Shifts: `>>` arithmetic (sign), `>>>` logical (zero-fill). Bitwise `& | ^ ~`. Logical `&& || not`.
- `include "path.snd"` (relative to the including file; recursive; de-duplicated; flat namespace).
- Visibility: `pub fn` / `pub let` (and `priv`, the default). `include` still splices the file, so
  everything it defines is callable from the includer, `pub` or not. `pub` marks the module
  surface: only `pub` names are reachable as `m::name` after `import m`, and only `pub fn` is
  exported by `sondc --shared`. A non-`pub` name that collides with another file's is renamed per
  file, so two files may each keep a private helper of the same name. Two `pub fn` of the same
  name spliced in by `include` are a compile error; through `import` they are told apart by
  their qualifier.

- An arena's memory dies at its closing brace, `return` included: `return` or assigning
  `alloc(r, n)` to a variable declared outside `arena r` is a compile error. Copy the data
  out (a number, or bytes into an outer buffer you allocate) instead of keeping the pointer.
  Calling a function with an arena pointer is not checked: the callee may keep it.

## Migrating from i64 pointers

The compiler no longer accepts an `i64` where a pointer is expected, and `[u8]`/`[]` are no
longer types. Rewrite each site once:

- **An integer is not a pointer.** Before: `set(16)` where `set(p: *u32)`: compile error
  (`expected *u32, found i64`). After: `let p: *u32 = ptr_from_int(16)` then `set(p)`, or pass
  a real pointer.
- **`[u8]` and `[]` no longer exist.** Before: `let b: [u8]`, `fn f(x: []u8)`. After: `u8[]`
  for the slice (`fn f(x: u8[])`), `*u8` for a pointer to a `u8`.
- **Walk words with `p[i]`, not `peek64(p + 8*i)`.** Before: `peek64(p + 8*i)` with `p` an
  integer. After: `p[i]` with `p: *i64`. Before: `poke64(p, v)`. After: `p[0] = v`.
- **Bytes to words go through `as`, not an integer.** Before: `let pw: *i64 = int_from_ptr(pb)`
  (an integer where a pointer is required). After: `let pw = pb as *i64`, then `pw[i]`.
- **`b[1:4]` shares memory.** Before: expecting a copy of the bytes. After: `let s = b[1:4]`
  then `s[0] = 9` also writes `b[1]`; the slice points into `b`.

## Tests are not optional
A program whose `test "..."` blocks do not cover 80% of its basic blocks is REJECTED. A file with
no test block does not build at all, and one whose tests measure nothing (all the work sitting in
`impl` methods, say) fails with `nothing measured: this entry answers for no instrumented code`.

## Legacy pattern (run a command, `lib/x86_64/linux/proc.snd`): DO NOT COPY its types
The signature below still passes addresses in `i64`, from before slices and typed pointers existed, and `peek32` has been removed (RFC-0026: use `*p` on a `*u32`). New code takes `u8[]` for the path and a typed argv; the file is on the migration list.
```sond
include "syscall-nums.snd"
fn run(path: i64, argv: i64) -> i64 {   // the CALLER builds argv (an i64 array terminated by 0)
    let pid = syscall(SYS_fork)
    if pid == 0 { syscall(SYS_execve, path, argv, 0)  syscall(SYS_exit, 127)  return 127 }
    if pid < 0 { return -1 }
    let st: i64[1]
    let ret = syscall(SYS_wait4, pid, st, 0, 0)
    if ret < 0 { return -1 }
    (peek32(st) >>> 8) & 0xff            // WEXITSTATUS
}
```
The caller builds argv and path (with poke8) in ITS OWN arrays and calls `run(path, argv)`.

## Do not reach for i64 first

A literal is an `i64`, and an omitted type is an `i64`, so code that is written fast ends up `i64` everywhere: text as `ptr: i64, len: i64`, flags as `0`/`1`, descriptors and addresses as integers. Each of those has its own type (`u8[]`, `bool`, `fd`, `*T`, `Money`). Read "Which type for what" in docs/implemented-language-surface.md before writing a signature, and when a function takes or returns text or bytes, the signature uses `u8[]`.

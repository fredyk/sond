# Sond: Implemented Language Surface (what the compiler accepts TODAY)

> **Core principle:** Sond is a language written by AI and used by AI.
> Hard-to-implement features are never avoided, the goal is a language in which it is
> *almost impossible* to make a programming or logic error: extremely hard for a human
> to write, yet extraordinarily hard for an AI to be wrong. Correctness guarantees
> always win over ease of authorship. (Full statement in `docs/rfc-0000-vision.md`.)

<!-- SOND-MD-BEGIN -->
> Ground truth for the CURRENT `sondc` (the RFCs describe much that is NOT implemented). **Use ONLY the constructs on this page.** Every error code, back end, target and corner case: `docs/implemented-language-surface.md`.

## Build, run, test

`sondc f.snd -o f` compiles (entry `main`; its value is the exit code). **A program without tests does not build**: `sond build/run/test f.snd` REJECT it unless its `test "..." { }` blocks reach ≥80% of its functions' basic blocks. Each test runs in a forked child; `assert(c)`, `assert_eq(a, e)`, `assert_ne(a, b)` (i64 only) from `include "x86_64/linux/testing.snd"`.

```sond
include "x86_64/linux/testing.snd"

struct Point { x: i64, y: i64 }

impl Point {
    fn sum(self) -> i64 { self.x + self.y }
}

struct Counter { n: i64 }

fn bump(c: *Counter, d: i64) { c.n = c.n + d }   // mutate through *Counter (no `&`)

fn total(s: i64[]) -> i64 {
    let mut t = 0
    for x in s { t = t + x }
    t
}

fn divmod(a: i64, b: i64) -> (i64, i64)
    requires { b > 0 }
{
    return a / b, a % b
}

fn main() -> i64 {
    let p = Point { x: 1, y: 2 }
    let c = Counter { n: 0 }
    bump(c, 10)
    let a: i64[3] = {1, 2, 3}
    let q, r = divmod(7, 2)
    print("total ")
    print_int(p.sum() + c.n + total(a[0:3]) + q + r)
    print("\n")
    0
}

test "parts" {
    let a: i64[2] = {4, 5}
    assert_eq(total(a[0:2]), 9)
    let q, _ = divmod(9, 4)
    assert_eq(q, 2)
    let c = Counter { n: 1 }
    bump(c, 2)
    assert_eq(c.n, 3)
    assert_eq(Point { x: 2, y: 3 }.sum(), 5)
}
```

## Syntax rules

- Statements end at the newline (no `;`). `//` and `/* */` comments. A block's value is its tail expression; `if` is an expression (`let m = if a > b { a } else { b }`).
- `fn` is TOP-LEVEL only, at most 6 parameters, no overloading (one name, one function). Parameters are copies: assigning to one changes only the callee's copy.
- `let x = 1` is immutable; `let mut i = 0` reassignable; `let mut n: i64` starts at 0. Omitting a type means `i64`.
- `-> (i64, bool)` returns two values: `return v, ok`; `let v, ok = f()`, `_` skips one. `-> ()` returns nothing.
- Text literals are `string` (NUL-terminated bytes): `let s: string = "hi"`, a parameter `s: string`; `"""..."""` is raw. `print("literal")` prints a literal only, no newline; `print_int(n)`, `print_char(c)`. No `println`, no format strings.
- `&` is only bitwise AND: there is no address-of. `!b`, `&&`, `||` on `bool` (`and`, `or`, `not` are not operators).
- `>>` arithmetic, `>>>` logical; bitwise and shifts bind TIGHTER than comparisons. Integer `+ - *` wrap mod 2^64. `/` and `%` must be proven safe: a divisor that is not 0 and no `MIN / -1` (`requires { b > 0 }` or `if b > 0` gives both).
- `'A'` is the integer 65; `0x3F8` is hex. Decimals (`10.25`) are `f64`: never money.
- Module-level: `let K = 64` (constant), `let mut count = 0` (state).
- `include "path.snd"`: relative to the file, then `lib/`, then the installed library; one flat namespace. `pub fn` is what a module exports.

## Which type for what

| The value is | Use | Not |
|---|---|---|
| text or bytes | `u8[]` slice (carries its length) | `ptr: i64, len: i64` |
| the address of one thing | `*T` (`*Point`, `*u8`) | an `i64` |
| a kernel descriptor | `fd`; owned: `File`, `Sock` (linear) | `i64` |
| a flag | `bool` | `0`/`1` |
| a byte, a 16/32-bit field | `u8`, `u16`, `u32` (`i8 i16 i32` signed) | masked `i64` |
| counter, size, index, length | `i64` | |
| money | `money<EUR>`, `12.34 EUR` | `f64`, untyped cents |
| a real number | `f64` (`f32`) | fixed point by hand |
| several related values | `struct` | a row of `i64` params |
| a failure | `-> (T, bool)`, `Result<T, E>` | a magic negative count |

`*T`, `fd` and `money<C>` never convert implicitly to or from integers. `[i64]`, `[]u8` are NOT types.

## Control flow

```sond
fn main() -> i64 {
    let mut i = 0
    for i < 3 { i = i + 1 }                // while
    for k in 0..i { print_int(k) }         // half-open; `k` is proven in 0..i
    for let mut j = 0; j < 2; j++ { i = i + j }
    let a: i64[4] = {1, 2, 3, 4}
    for x in a { if x == 3 { break } else if x == 1 { continue } }
    for { break }                          // infinite; break / continue
    if i == 4 { return 0 }
    1
}
```

No `..=`, step or reverse range: use the three-part `for`. `for i in 0..n` is THE way to walk a buffer: `b[i]` needs no guard.

## Arrays, views, slices

- `let a: i64[N]` stack array (no `mut` needed to write `a[i]`); `= {e0, e1}` initializes; `a.len` is N; a constant index out of range is a compile error. At module level, a `.data` table.
- `T[n]` fixed view (`u8[16]`, `u32[4]`): elements at their width, sign from the element type; a variable `n` needs a bound (`requires { n >= 0 && n <= 64 }`). Bytes: `let b: u8[64]`, `b[i] = v`.
- `T[]` slice = pointer + length: `s.len`, `s[i]` bounds-checked, `s[lo:hi]`, `s[:hi]`, `s[lo:]` share memory. Pass a slice so the callee knows the length: `fn sum(s: i64[])`, call `sum(a[0:N])`.
- `a ++ b` joins two slices (`let x: u8[] = buf[0:2]`) into new memory from the innermost `arena` (or the heap with `x86_64/linux/heap.snd`); two literals join at compile time.

## Structs, enums, generics

- `struct P { x: i64, y: f64 }`; `P { x: 1, y: 2.0 }` or `let p: P` (zeroed); methods in `impl P { fn m(self) -> i64 {..} }`, `p.m()`.
- **Value vs pointer**: a struct parameter is read-only; to mutate take `*P` and pass the variable: `fn inc(c: *P) { c.x = c.x + 1 }`, `inc(p)`. Methods fix the kind: with `fn m(self)` the struct is a value and never `*P`; with `fn m(self: *P)` it is always `*P`. `a[i].x` on an array of structs is refused: keep the element behind its own `*P`.
- `enum Shape { Circle(i64), Square(i64) }`; `match s { Circle(r) => 3 * r * r, Square(w) => w * w }`.
- Generics: `fn first<T>(a: T, b: T) -> T`, `struct Pair<T> { a: T, b: T }`, `vec_new<i64>()`. A body uses only what its bounds grant (E2903): `<` needs `T: Ordered`, `+ - * /` `Number`, `% & |` `Integer`, `==` `Equatable`; a bare `T` is only moved.

```sond
include "any/result.snd"

fn half(n: i64) -> Result<i64, i64> {
    if n % 2 != 0 { return Err(n) }
    Ok(n / 2)
}

fn quarter(n: i64) -> Result<i64, i64> {
    let h = half(n)?                        // the Ok value, or return the Err
    half(h)
}

fn main() -> i64 { result_or(quarter(8), -1) - 2 }
```

`Option<T>` (`Some(v)`, `None`) is in `any/option.snd`.

## Lambdas

`fn(x: i32) -> i32 => x * k` or `{ block }`; type `fn(i32) -> i32`. A lambda passed where it is called may read the caller's locals; one returned or stored in a field captures nothing. A function's name is a value of its type.

```sond
fn apply(xs: i32[], f: fn(i32) -> i32) -> i32 {
    let mut s: i32 = 0
    for x in xs { s = s + f(x) }
    s
}

fn main() -> i64 {
    let a: i32[3] = {1, 2, 3}
    let k: i32 = 10
    let r = apply(a[0:3], fn(x: i32) -> i32 => x + k)
    if r == 36 { 0 } else { 1 }
}
```

## Concurrency

- `spawn work(buf)` or `spawn { .. }` runs on a new thread, joined when the function ends; the block copies what it names (no assigning to it). Races on shared memory are compile errors.
- `let a ~~ b = par one() ~~ two()` runs the calls in parallel and binds each result.
- Channels (`include "x86_64/linux/channel.snd"`): `let c = chan_new(capacity, words)`, `send(c, m)` (MOVES the buffer `m`, an `i64[words]`), `recv(c, m)`, `chan_close(c)`.
- `fork(conn) { serve(conn) }` gives a `proc` that must be `wait`ed or `detach`ed once; prefer `spawn`/`par`.

## Memory

- `arena r { let buf = alloc(r, 4096) }`: zeroed memory freed at the brace; it may not escape (no return, no outer store, no `spawn`).
- Heap (`include "x86_64/linux/heap.snd"`): `heap_alloc(n) -> u8[]` (index it under `i < b.len`); `let p, at = heap_alloc_ret_addr(n)` when the address is needed (`at.addr`). A pointer has no integer to take.
- `Vec<T>` (`x86_64/linux/vec.snd`): `let v = vec_new<i64>()`, `vec_push(v, x)`, `vec_get(v, i)`, `vec_len(v)`. `HashMap<K, V>`: `hashmap_new`, `hashmap_put`, `hashmap_get`, `hashmap_has`.

## Owned descriptors and money

- `linear type File` (in `x86_64/linux/io.snd`): from `let f: File = fd` on, every path calls `close_fd(f)` exactly once; `read_buf(f, buf, n)` and `write_buf` borrow. Check `fd < 0` BEFORE binding. `fd_stdout()` is in `x86_64/linux/fd.snd`.
- `money<EUR>`: `+ -` and comparisons within one currency, `*` by an integer; no `/`, no `as`, overflow traps. `money_minor(m)`, `money_from_minor(n)`; division and tax in `any/money.snd`.
- Transactions (`any/db/tx.snd` + a driver `impl Tx for host {..}` + `use Tx`): `let o = transaction tx in conn isolation serializable retry 3 { .. rollback 2 .. }` commits at the end of the body; `match o { Committed => .., RolledBack(c) => .., Exhausted => .., Failed(c) => .. }`. No `return` or `spawn` inside; a call reaching `print`, a `syscall` or `spawn` goes in `after commit { .. }` (E2225). PostgreSQL driver: `include "any/db/postgres/tx_driver.snd"`, `pgtx_handle(pgx_connect(..))`.
- Replicated mode (`sondc app.snd --replicas=h1:7000,h2:7000,h3:7000`): the program reaches the outside only through `rep_accept`/`rep_read`/`rep_write`/`rep_close`, `rep_time_ns()`, `rep_random()` and `rep_read_file(path, buf, cap)`; with `use Tx` it also needs `include "any/db/tx_log.snd"` and `use TxLog` (PostgreSQL: `any/db/postgres/tx_log.snd`).
- `let mut stock = 10` at module level, then `on change stock(old, new) { .. }` runs when a write changes it (`on write` on every write).

## Contracts (proven at compile time)

`fn f(x: i64) -> (q: i64) requires { x >= 0; x < 100 } ensures { q > x } { x + 1 }`: an unprovable `ensures` REJECTS the program; callers must prove `requires`. Also `fn get(i: i64 where 0 <= i && i < 10)`, `type Percent = i64 where self >= 0 && self <= 100`, `old(x)` in `ensures`, `forall(i in 0..N): P`, a loop `invariant`, `lemma`.

## Raw memory, unsafe files

**⛔ Raw memory is the LAST resort**: only for registers, syscall out-parameters, ABI layouts, FFI. Everything else uses slices, views and structs, whose indexes the compiler proves. A file whose first item is `unsafe` may use `*p`, `*p = v`, pointer arithmetic, `ptr_from_int`, `ptr_of`, `asm`, `syscall`, each inside an `unsafe { .. }` block of at most 20 lines, which is also an expression and always a scope: a name bound in it ends with it (`let pid = unsafe { syscall(39) }` keeps one). Port-space I/O uses `inb`/`outb`.

```sond
unsafe

fn pid() -> i64 { unsafe { syscall(39) } }

fn main() -> i64 { if pid() > 0 { 0 } else { 1 } }
```

## Intrinsics, SIMD, feature flags

Arithmetic intrinsics, branch-free and total: `mulhi_u64(a, b)` / `mulhi_i64(a, b)`, `mullo_u64(a, b)` / `mullo_i64(a, b)`, `rotl64(x, n)` / `rotr64(x, n)`, `rotl32(x, n)` / `rotr32(x, n)`, `bswap64(x)` / `bswap32(x)` / `bswap16(x)`, `clz64(x)` / `ctz64(x)` (64 for `x == 0`), `popcount64(x)`, `addc_u64(a, b, c)` / `subb_u64(a, b, c)` (carry or borrow, 0 or 1); multi-word add: `c = addc_u64(a, b, c)`.

SIMD: `u8x16 u16x8 i16x8 u32x4 u64x2`; 256-bit `u32x8` etc. only in a `#[target_feature(avx2)]` fn called inside `if cpu_has_avx2() {..}`. `u32x4(a, b, c, d)`, `u32x4_splat(x)`, `u32x4_load(view, i)`, `vstore(view, i, v)`, `vlane(v, k)`, lane-wise operators.

Features: `feature premium;` declares; `#[feature(premium)]` / `#[feature(!premium)]` gate the next top-level item or an `include` on the same line; `sondc app.snd --feature=premium`. Gating on a name no `feature NAME;` declares is an error, and so is `--feature=` for a feature nothing declares.
<!-- SOND-MD-END -->

# Full reference

> Everything the CURRENT `sondc` accepts, with the error codes, back ends, targets and corner cases
> the compact reference above leaves out. The RFCs describe much that is NOT implemented.

## Libraries (`include "path.snd"`, relative to the including file; recursive, flat namespace)

In `lib/`: `any/crypto/` (chacha20, poly1305, sha256/512, x25519, ed25519, hkdf, noise-ik), `any/hash/siphash`, `any/strings.snd` (strlen/memcpy/streq/itoa/atoi), `any/net/udpframe` (Ethernet, IPv4 and UDP headers), `x86_64/linux/` (heap, bytes, vec, map, lexer, testing, io, proc, net, netinfo, bpf, xdp, xdpudp, poll, http), `x86_64/net/`.

## Feature flags

`feature premium;` declares one. `#[feature(premium)]` keeps the next top-level item (or, on the same line, an `include`/`import`) only when active, `#[feature(!premium)]` only when not. Activate: `sondc app.snd --feature=premium` (repeatable). Gating on a name no `feature NAME;` declares is a compile error, and so is `--feature=NAME` for a feature nothing declares.

## Program shape

- `fn name(params) -> Type { ... }`; parameters `name: Type`, comma-separated. Scalars: the integer types `i8 i16 i32 i64 u8 u16 u32 u64`, `bool`, `f32`, `f64`, `Money`, `fd`, and the pointer `*T`. Omitting a type defaults to i64, which is a convenience for throwaway code and NOT a recommendation: see "Which type for what". `[i64]`, `[]u8`, `[u8]` are NOT types (use `u8[]` for the slice, `*u8` for the pointer).
- The **entry** is `main` (hosted/freestanding) or `efi_main` (UEFI); else the LAST function; its value is the exit code or EFI status.
- At most 6 args. Statements are newline-terminated (no `;`); `//` line comments and `/* */` block comments (they do not nest; one spanning lines ends the line it started on). A block's value is its tail expression.
- `"""..."""` is a raw string: newlines and `"` kept as written, no escapes.
- `()` is the unit value: `-> ()` means no return type, `()` stands alone as a statement or after `return`; it cannot be bound or passed.
- `++` joins two string literals or two list literals while the program is read (`"ab" ++ "cd"`, `let T: i64[3] = {1, 2} ++ {3}`). At run time it joins two slices of one element type (`a ++ b`, `a: T[]`, `b: T[]`) into a new slice whose memory comes from the current arena: the innermost open `arena` block, or the heap (`include "x86_64/linux/heap.snd"`) outside every arena; with neither it is refused. Anything else (different element types, a number) is refused naming both types.
- `(pub|priv)? extern fn name(params) -> Type`, no body, DECLARES a function defined elsewhere; it takes contracts.
- **Ports** (RFC-0014): `(pub)? port Name { fn sig() ... }` declares an interface (bodyless signatures with contracts); `impl Name for host { fn ... }` implements it for one target and `use Name` binds the active target's implementation. `port` is a keyword only at the start of a top-level declaration (`port Name {`): a variable, parameter, global, function or field called `port` keeps working. `iface` is refused with an error naming `port`.

## Types

- `i64`: 64-bit signed integer; NOT a pointer. `bool`: `true`/`false`.
- `*T`: pointer to a `T` (`*u8`, `*i64`, `*Point`). Its own type: no implicit conversion to or from an integer, nor between pointers to different pointees, in arguments, returns, `let`, assignment, fields and globals. Pointer arithmetic (only in an `unsafe` file, RFC-0025) is in units of the pointee on a scalar pointer (`p + 1` on a `*u32` is 4 bytes further; `p - q` counts elements) and in bytes on a `*Struct`.
- A string literal `"..."` is a pointer to its NUL-terminated bytes (`text_view(s)`); no `cstr`. A `let` that holds one is declared `string` (`let s: string = "hi"`).

Integers and pointers cross in one direction only:
- `ptr_from_int(x)`: integer address to a typed pointer (MMIO, `syscall` ABI), `unsafe` file only; the destination types it: `let r: *u32 = ptr_from_int(0x4000_0000)`.
- A pointer has no number to take: `int_from_ptr` is gone (E2508), in every function. The address is asked for where the memory is made, `let p, at = heap_alloc_ret_addr(n)` (RFC-0028), and every refusal of a pointer used as an integer names that road. `at` is a `Pointer`, a built-in struct of one field, `at.addr: i64`; it can be passed and stored like any struct, but it is not dereferenced (`*at` is E2507) and no operator applies to it (`at + 8` is refused): only `.addr` gives the number. The first target can be typed by its destination: `let p: *Point, at = heap_alloc_ret_addr(16)`. `pic16` builds refuse `heap_alloc_ret_addr` by name: that target has no heap (a `--freestanding` build keeps it).
- `ptr_of(b)`: the address of a view's or slice's first element, as a scalar pointer (`*u8` for `u8[]`), `unsafe` file only.
- Retag with `as`: `p as *i64`, only from a pointer, fixed view or slice, never an integer.

Decimals (`10.25`) compile as `f64`: not for money.

## Which type for what

`i64` is the type of a literal and the default of an omitted annotation. That makes it the easy choice, not the right one. Pick the type that says what the value IS:

| The value is | Use | Not |
|---|---|---|
| a text or a byte buffer, owned or borrowed | `u8[]` (a slice carries its length; `string` literals are `*u8` views) | `ptr: i64` plus `len: i64` |
| the address of one thing | `*T` (`*Point`, `*u8`); allocation through `let p: *T` and `free(p)` | an `i64` that holds an address |
| a kernel descriptor (file, socket, pipe, epoll) | `fd`; a resource that must be closed exactly once is a `linear type` (`File`, `Sock`) | `i64` |
| a yes/no, a flag that is on or off | `bool` | `0`/`1` in an `i64` |
| one byte, a character code, a wire-format byte | `u8` | `i64` masked with `& 255` |
| a 16 or 32 bit field of a protocol, a register, a file format | `u16`, `u32` (`i16`, `i32` when signed) | `i64` with manual masking |
| an index or a length inside a slice | `i64` today (slices index with `i64`); keep it, but never store it as a pointer | a pointer packed in it |
| an amount of money | `money<C>` (`money<EUR>`, RFC-0022); a column of amounts is `i64[]` of minor units | `i64` cents with no type |
| a decimal quantity with fixed scale | `decimal<P,S>` (RFC-0023) | `f64` or scaled `i64` with no type |
| a real number | `f64` (`f32` for wire or GPU formats) | `i64` fixed point by hand |
| an error or a status | a named result the caller must check, or a multiple return (`-> (i64, bool)`, RFC-0027) | a magic negative `i64` shared with a count |
| a bundle of related values | a `struct` | several `i64` parameters in a row |

Rules of thumb:
1. If a value has a meaning that `i64` arithmetic would not respect (it is an address, a descriptor, an amount of money, a flag), it gets its own type, and the compiler refuses to mix them. That is what `*T`, `fd` and `money<C>` are for.
2. A function that receives text or bytes takes `u8[]` and returns `u8[]` (or writes into a slice the caller passes). A signature with `ptr: i64, len: i64` is a bug: the pointer and the length can disagree, and nothing checks them.
3. Narrow types are real: they wrap at their width, compare unsigned when unsigned, and both backends (x86-64 and AArch64) support them. Use them for protocol and format fields so that the width is written down once, in the type.
4. `i64` is right for counters, sizes of things in memory, loop indices, timestamps in a fixed unit, and the result of arithmetic that must not wrap at 32 bits. When in doubt about the width of an arithmetic result, `i64` is the safe one; when in doubt about WHAT the value is, it is not an `i64`.

### File descriptors: `fd`

`fd` is its own type for a kernel descriptor (files, sockets, pipes, epoll), NOT an integer.

- No implicit conversion between `fd` and an integer anywhere (argument, return, `let`, field, global); no arithmetic or ordering. `==`/`!=` compare two `fd`s only.
- `fd_is_valid(f)` is `true` for a non-negative descriptor; a failed call carries `-errno`.
- Bridges, for raw syscalls only: `fd_from_int(n)`, `int_from_fd(f)`. `write(fd, "text")`, `read`, `close`, `poll` take `fd`.
- Streams: `include "x86_64/linux/fd.snd"`, then `fd_stdin()`, `fd_stdout()`, `fd_stderr()`.

### Linear kinds: `linear type Name` (RFC-0013 step 1)

A top-level `linear type Name` makes `Name` an OWNED kind: a value of it is consumed EXACTLY once on every path. Zero uses on a path (a leak) and a second use (a use-after-close) are compile errors naming the function, the variable, the line and the call to write. The representation is the machine word. The library declares `File` (`lib/x86_64/linux/io.snd`) and `Sock` (`lib/x86_64/linux/net.snd`); `close_fd(f: File)` is the consuming use for either.

```sond
include "x86_64/linux/io.snd"

fn first_bytes(buf: u8[]) -> i64 {
    let fd = open_file_str("/etc/hostname", O_RDONLY, 0)
    if fd < 0 { return fd }          // a failed open has nothing to close: the error is a plain i64
    let f: File = fd                 // ownership begins HERE, at the typed binding
    let n = read_buf(f, buf, 8)      // a borrow: reading does not consume
    close_fd(f)                      // the one consuming use
    n
}
```

- A **use** is passing the variable, bare, to a parameter of linear kind. Reads and writes (`read_buf(f, ..)`, `write_buf(f, ..)`, `syscall(.., f, ..)`) borrow it by value. A variable never bound with a linear annotation (a raw descriptor, a pipe, one handed across a return, a `fork` or a TLS session) stays outside the count.
- **Branches**: spent only if spent on EVERY path that continues; an `if` without `else` keeps the value owed. A `return` that abandons a value still owed is refused.
- **Loops**: a value live when the loop starts may be consumed inside only on a path that RETURNS (`close_fd(f)` right before `return`); a value bound inside the body must be settled before the body ends.
- `let g: File = f` MOVES `f` (it is spent); assigning over a live value is refused; a parameter of linear kind is owed inside its function like any binding.
- The settle primitive is recognised by name (`close_fd`): its own parameter arrives already consumed.
- `linear` is a contextual keyword: a variable, parameter or function named `linear` still compiles.

### Money: `money<C>` (RFC-0022)

`money<EUR>`: an i64 count of minor units of one currency, which is part of the type.

- Literals carry exactly the currency's minor digits: `12.34 EUR`, `500 JPY`, `1.234 KWD`; `12 EUR` is whole units. Codes: ISO 4217.
- Allowed: `+`, `-`, comparisons between amounts of one currency; `*` by an integer; unary `-`.
- Refused (E2201-E2210): mixing currencies or an amount with a number; `/`, `%`; `as` either way; any implicit conversion.
- Bridges: `money_minor(m)`; `money_from_minor(n)` takes its currency from its typed destination. Division, tax, conversion, allocation: `lib/any/money.snd`, each with a rounding mode.
- Overflow in `+ - *` and unary `-` traps (SIGILL on x86-64), also in a `wrapping fn`; `dec_*` returns an error value instead.

### Transactions (RFC-0022 part B)

`include "any/db/tx.snd"`, an `impl Tx for host { .. }` driver and `use Tx`, then:

```sond
let o = transaction tx in conn isolation serializable retry 3 ensures { ok(tx) } {
    let row = for update tx_row(tx, "select * from stock where id = $1", id) nowait
    if row < 0 { rollback 2 }               // RolledBack(2)
    savepoint points { if add_points(tx) < 0 { rollback to points } }
    after commit { notify(id) }             // runs once, after COMMIT succeeds
}
match o { Committed => .., RolledBack(c) => .., Exhausted => .., Failed(c) => .. }
```

- A transaction is an expression of type `TxOutcome`; it commits when its body ends and rolls back on `rollback [code]`. Its value must be used: bound and read, returned, or the block's value (E2220).
- `retry N` (a literal, E2231) re-runs the body on a serialization failure or a deadlock, waiting 1, 2, 4 .. 100 ms; past `N` the outcome is `Exhausted`. Any other error is `Failed(code)`; a false `ensures` at commit is `Failed(2230)`.
- `transaction t2 in tx { .. }` inside `tx` is a nested transaction (a savepoint); no `retry` (E2223) and no `isolation` on it.
- Refused in a body: `return`, or `break`/`continue` leaving it or a savepoint (E2221); `rollback to` outside its savepoint (E2222); assigning a name declared outside the body (E2224); `spawn`, `par`, `graph`, `fork` (E2226); a query literal that already locks (E2228).
- Refused too: a call that reaches an effect no rollback undoes, `print*`, `write`, a `syscall` that acts outside the process, `spawn`/`par`/`graph`/`fork`, a channel `send` (E2225; the message names the path). `#[idempotent]` (safe to repeat) or `#[effect(reversible)]` (acts through the transaction) on a `fn` stops the search; `after commit { .. }` allows them.
- A locked row may not leave its transaction: read in `after commit`, in a `rollback` code, or stored outside the nested transaction that locked it (E2227).
- Locks in an order known to be wrong (E2229): one query with literal keys descending, or `k + 1` before `k`, or two variables locked in one order and elsewhere in the other; `#[lock_rank(N)]` on a query constant, taken in decreasing rank. Lock a set of keys with `tx_rows_ordered(tx, sql, keys, mode, out)`, a `Tx` method (a driver writes it with `tx_key_after` and `tx_spread`); an order the compiler cannot read compiles and is left to `retry`.
- `transaction`, `savepoint`, `rollback`, `after`, `commit`, `update`, `nowait`, `skip`, `locked` are contextual: they stay usable as names.
- PostgreSQL: `lib/any/db/postgres/tx_driver.snd` is the `Tx` driver (`let db = pgtx_handle(pgx_connect(..))`). The first error of a statement aborts the transaction: later statements are not sent, and the commit rolls back and answers it, so 40001 and 40P01 reach `retry`. `tx_lock_row` answers the row's first column as an integer, -1 for no row; `tx_query` writes the rows' columns as integers into `out` and answers the row count.
- In replicated mode (RFC-0018, `--replicas`) a program with `use Tx` also includes `any/db/tx_log.snd` and has `use TxLog` with a provider (refused otherwise). The leader runs each attempt against the database and records its id and what its body read in `sond_tx_log`, inside the attempt, before COMMIT; the followers replay it from the log without the database. A new leader asks the database (`tx_log_resolve`) about an attempt its predecessor left open: committed, it is not run again; not committed, it runs again under a new id. A program never calls `tx_log_*` itself. PostgreSQL's provider is `lib/any/db/postgres/tx_log.snd` (table `sond_tx_log`, made when missing).
- Not yet: `for update` gives the driver's `i64`, not a `Locked<T>`.

### Replicated mode (RFC-0018)

`sondc app.snd --replicas=a:7000,b:7000,c:7000 -o app`; each replica runs with `SOND_REPLICA_ID` and `SOND_REPLICA_DIR`.

- Inputs and outputs go through the runtime's interceptors only: `rep_listen`, `rep_accept`, `rep_read`, `rep_write`, `rep_close`, `rep_bytes(n)` for buffers, `rep_time_ns()` (the wall clock), `rep_random()` (64 random bits) and `rep_read_file(path, buf, cap)` (the file from its start, at most 64 KiB). The leader performs each one and logs its result; a replica replaying the log gets the logged result: the same time, the same bits, the same bytes, whatever the file holds by then.
- Refused: `spawn`, `par`, `fork`; a `syscall`, `print` or `write` the program reaches, also inside a port provider it `use`s; a flow from an `unreplicated` variable into replicated state.

## Expressions

- Literals `42`, `0x3F8`, `'A'` (== 65) are integers.
- Arithmetic `+ - * / %`; bitwise/shift `& | ^ << >> >>> ~`. `>>` is ARITHMETIC, `>>>` LOGICAL; rotate with `rotl64`/`rotr64`. They bind TIGHTER than comparisons: `r & 0x20 == 0x20` is `(r & 0x20) == 0x20`.
- Integer `+ - *` and unary `-` wrap mod 2^64 at run time, in every function (`wrapping fn` changes only what the compiler proves at compile time); only money arithmetic traps on overflow (RFC-0012 section 9, RFC-0022).
- Unary `-x`, `~x`, `!b` (boolean only; the word `not` is not an operator). Comparisons `== != < > <= >=` give `bool`; `&&`, `||` short-circuit. The words `and` and `or` are not operators either: they are plain names, and where an operator would go the compiler refuses them with an error that names `&&` or `||`.

## Statements and control flow

```sond
let x = 10          // immutable
let mut i = 0       // mutable (`let mut n: i64` starts at 0); assign only to `let mut`
if cond { .. } else { .. }
for i < 10 { .. }   // while-style loop
for i in 0..10 { .. }   // half-open; bounds may be variables
for let mut i = 0; i < n; i++ { .. }
for x in s { .. }       // foreach over a slice/array
for { if done { break } }   // infinite loop; `continue` too
return 0            // early return
spawn work(buf)     // run a call on a new thread, joined at the end of this function
spawn { report(n) } // the block form: captures by value, copied at the spawn (RFC-0010)
```

`spawn { .. }` copies each variable it names from the function at the `spawn` statement; a struct
travels by value, a pointer or slice is shared and the race checker treats it as for `spawn f(p)`.
The block may not assign to what it captured (E3002), and a captured name needs a known type (E3004).

`if` is an expression (`let m = if a > b { a } else { b }`); `else if` chains to any depth.

The left side of `=` is a place: a variable, an element `a[i]`, a field `s.f` (also of a field,
`o.a.v`, and an inherited field), or `*p` in an `unsafe` file. `q, r = f()` stores each value a
function returns into its own place, `_` skipping one (RFC-0027). Anything else is refused with its
line: a literal, a call, an operator, a cast or an `if` holds no storage (E3101); a field of a
number, a field the struct does not have, or a field of a struct a call returns by value (bind it
first) is E3102; a function's name is E3103. A field of an element of an array of structs is a
place (`a[i].x = v`).

An `if`, a `match` or a transaction that STARTS a statement ends it at its closing `}` when the next
token can only start an expression (`*`, `-`, `&`, `!`, `(`, `[`): `if c { return 1 } *p = v` is the
`if` and then the store, on one line exactly as on two. An operator that only continues an
expression (`+`, `==`, `.`, `as`, ..) still continues it (provisional), and an `if` used as an
operand keeps every operator (`let x = if c { 1 } else { 2 } * 3`, `(if c { 1 } else { 2 }) * 3`).

A construct a back end has no code for stops the build with E3110, naming the function and the
line (``function `f` at line 4: assigning to .. is not supported by the aarch64 back end yet``); a
crash report ("internal compiler error") is only ever a bug in the compiler.

**`for i in 0..n` is the way to walk a buffer**: `i` is PROVEN in `0..n`, so `px[i]` needs no guard. No `..=`, step or descending form: use the three-part loop.

### Constraints
- **Functions are TOP-LEVEL only** (no nested `fn`; a lambda is an expression, see "Lambdas and callbacks"). **Parameters are copies**: `a = a + 1` in a body changes only the callee's copy; a struct parameter stays read-only (take `*S` to mutate it).
- A stack array `let a: i64[N]` needs NO `let mut`; only reassigned scalars do.
- No `println`: use `print`, `print_int`, `print_char`, `serial_print`.

## Arenas (RFC-0013 step 2)

```sond
arena request {                    // one lexical arena
    let buf = alloc(request, 4096)  // zeroed, 8-byte aligned
}                                  // everything the arena mapped is unmapped here
```

- `arena NAME { .. }` is a statement. Released at the closing brace and on every early exit (`return`, `break`, `continue`). Arenas nest; an inner one may allocate from an outer one.
- `alloc(NAME, n)` is valid only inside the arena's braces. Blocks are 4 MiB then 16 MiB (a larger request maps one that fits).
- Escape check (compile error): arena memory may not be assigned to an outer variable, returned, stored through an outer array/struct/pointer, written to a global, or given to a `spawn`. A plain number may leave; a pointer read back from the arena is arena memory.
- A run-time `a ++ b` inside an arena takes its memory from the innermost one, and is arena memory for the escape check.
- Targets: x86-64 Linux host only; `aarch64`, `pic16`, `--uefi`, `--windows`, `--freestanding` refuse it.

## Module-level globals

CONSTANT integer initializer; `let mut` keeps state: `let POLY = 0xEDB88320`, `let mut counter = 0`.

## Reactivity: `on change` / `on write` (RFC-0019)

A top-level block runs when a module-level `let mut` is written.

```sond
let mut stock = 10
on change stock(old, new) { if new < 5 { print("low\n") } }   // only when the value differs
on write stock(old, new) { print_int(new) }                    // every write, same value included
```

- `NAME` is a module-level `let mut` of a primitive or a struct (not an array, enum, pointer, view or local); `old`/`new` are read-only.
- A struct is watched as a whole. `on change` on a struct needs `equals` in its `impl` (`fn equals(self, other: S) -> bool`), else a compile error; `on write` needs none.
- Refused: a write reachable from its own variable's block (directly, via calls or a cycle); a mutable pointer, view, slice or `addr_of` of a watched variable; `atomic_*` on one; a block taking a lock its own write holds; assigning `old`/`new`.
- Not implemented yet: replicated mode (RFC-0019 section 6). Left out of the first version by design (section 7): watching a single struct field (watch the struct and use `equals`) and locals.

## Contracts (requires / ensures)

PROVEN AT COMPILE TIME for every input; an unproven postcondition REJECTS the program. The prover handles straight-line bodies, loops with a VERIFIED `invariant`, and calls (the caller proves the callee's `requires`; its `ensures` flows back).

`fn f(x: i64) -> (q: i64) requires { x >= 0 } ensures { q >= 0 } { x }`. Propositions are newline or `;` separated (implicit AND); `-> (name: Type)` names the result; parameters are in scope in both. A parameter's **`where` refinement** (`fn get(i: i64 where 0 <= i && i < 10)`) is a `requires` on it.

- `type Percent = i64 where self >= 0 && self <= 100`: a refined alias; on a parameter it is a `requires`, on a result an `ensures`, on a `let` a proven refinement. Not allowed inside another type or as a struct field.
- `old(e)` in an `ensures`: the value `e` had on entry (`ensures { r == old(x) + 1 }`). No calls inside `old`.
- `forall(i in 0..N): P` / `exists(i in 0..N): P` as a proposition; `N` known when the program is read (a literal or a module-level constant, at most 256 values).
- `lemma name(params) requires { .. } ensures { .. } { proof }`: proven once; calling `name(args)` in a body adds its `ensures` as a fact.
- `e?` in a function returning `Result<T, E>` (`include "any/result.snd"`): the `Ok` value, or `return Err(..)`.

## Builtins: provided by the COMPILER (no `include`; everything else is a `.snd` library)

### All targets
- `print("literal")`: a STRING LITERAL EXACTLY as given, NO automatic newline. `print_int(n)`: decimal.
- `*p` reads and `*p = v` writes through a typed scalar pointer (`*u8`, `*i32`, `*u64`, `*f64`, ..., RFC-0026) at the pointee's width; a signed pointee sign-extends; a literal that does not fit the pointee is E2506; a bare INTEGER is not a pointer.
  **⛔ Raw memory is the LAST resort.** Only for memory-mapped registers, syscall out-parameters, ABI/kernel layouts, FFI buffers. Everything else goes through `T[]` slices, `T[n]` fixed views and `struct`s, whose every index the compiler PROVES. Bytes: `let b: u8[n]`, `b[i] = v`.
  `peek8/16/32/64`, `peekf32/f64`, `poke8/16/32/64`, `pokef32/f64` no longer exist, in any file (E2505): `*p` / `*p = v` on a typed pointer replace them.
  Only a file whose first item is `unsafe` (RFC-0025) may use `*p`, pointer arithmetic, `as *T` of a number, `ptr_from_int`, `ptr_of`, `asm`, `syscall` (E2501-3), and inside it only within an `unsafe { .. }` block of at most 20 lines (E2515 outside a block, E2516 over 20 lines, E2517 a block in a normal file). The block is a scope of its own in every position: a name bound in it ends with it, so a value needed after it is bound to the block (`let pid = unsafe { syscall(39) }`) or declared before it and assigned inside; assignments, stores, `return` and `break` act on the code around it. A block that starts a statement and ends its enclosing block is that block's value: `fn f() -> i64 { unsafe { syscall(39) } }` returns it. Where a value is expected the block is an expression whose value is its final expression (a block of one expression is that expression, so `let v: u8[] = unsafe { ptr_from_int(a, n) }` works): `let x = unsafe { syscall(39) }`, `x = unsafe { .. }`, `return unsafe { .. }`, `f(unsafe { .. })`, `a + unsafe { .. }`; the same rules and line count apply. `unsafe fn` is not Sond (E2518).
- `let a: i64[N]`: fixed array of N words on the stack; `a[i]`; `a.len` is N. A constant index outside `[0, N)` is a compile error. `= {e0, e1, ...}` initializes in order; at MODULE level a shared `.data` table (`K[64]`). `a[i]` is the 8-byte WORD at `a + i*8`; for BYTE buffers use a `u8[n]` view.
- **Fixed-size views** `T[n]`: a base address indexed at the ELEMENT's width, one word at runtime. `n` is a literal (`u32[16]`) or a parameter/local holding the length (`u32[n]`). Elements `u8`/`i8`, `u16`/`i16`, `u32`/`i32`, `f32`, `i64`; the SIGN follows the element (`0xFF` is 255 via `u8[n]`, -1 via `i8[n]`). `let ar: i32[n]` RESERVES n zeroed elements; `= {10, 20, 30}` also writes them; `= <address>` binds that address (`heap_alloc(..)`, `base + K`). Every index is PROVEN against the view's length (`for i in 0..n` needs no annotation; another buffer's length is rejected). Declared in a function it reserves on EVERY call.
- **Slices** `T[]`: pointer plus runtime length, TWO words. `s.len`; `s[i]` bounds-checked; `s[lo:hi]` is a no-copy sub-slice (also `s[:hi]`, `s[lo:]`). Slicing a fixed view (`b[1:4]` on a `u8[8]`) yields a `T[]` that SHARES its bytes; a constant bound outside the view is a compile error. Pass a slice so a fn knows the length: `fn sum(s: i64[])`.
- **Structs** (one word per field: i64-class or `f64` as IEEE bits). `struct Point { x: i64, y: i64 }`; `let p = Point { x: 1, y: 2 }` or `let p: Point` (zeroed); `p.x`, `p.x = 5`. **Methods**: `impl Point { fn sum(self) -> i64 { self.x + self.y } }`, called `p.sum()`. **Value vs pointer**: a value struct passed to a fn is read-only (mutating it is a compile error); to mutate, take `*Point` (no `&`): `fn inc(c: *Point) { c.x = c.x + 1 }`.
  **Arrays of structs** (RFC-0031 section 8): `let a: Point[3]` (zeroed), `let mut G: Point[4]` at module level, `ps: Point[]`, `let ps: Point[] = heap_alloc(64)` (4 elements), and a slice field `slots: Point[]`. Element `i` sits `i * 16` bytes after element 0 (a struct is 8 bytes per field, with no padding). `a[i].x`, `a[i].x = v`, `a[i].p.q`, `a[i].s[j]`, `a[i] = p` (copies); `f(a[i])` and `let e: *Point = a[i]` take the element's address, `let t = a[i]` copies it. Indexes into `S[n]` and `S[]` are proven like any view or slice. `p[i]` on a `*S` has no length to check: a normal file refuses it (E2501, take an `S[]`); an `unsafe` file indexes it inside `unsafe { .. }`.
- `write(fd, "literal") -> i64`: raw syscall (hosted/freestanding).

### Arithmetic intrinsics (all targets)

Branch-free, total. `mulhi_u64(a, b)` / `mulhi_i64(a, b)`: high 64 bits of the product; `mullo_u64(a, b)` / `mullo_i64(a, b)`: low 64. `rotl64(x, n)` / `rotr64(x, n)`, `rotl32(x, n)` / `rotr32(x, n)`; `bswap64(x)` / `bswap32(x)` / `bswap16(x)`; `clz64(x)` / `ctz64(x)` (64 for `x == 0`), `popcount64(x)`; `addc_u64(a, b, c)` / `subb_u64(a, b, c)`: carry / borrow (0 or 1); multi-word add: `c = addc_u64(a, b, c)`.

### SIMD vectors (docs/perf-simd.md)

128-bit `u8x16 u16x8 i16x8 u32x4 u64x2`; 256-bit `u8x32 u16x16 i16x16 u32x8 u64x4` only in a `#[target_feature(avx2)]` fn, called inside `if cpu_has_avx2() {..}`. `u32x4(a, b, c, d)`, `u32x4_splat(x)`, `u32x4_load(view, i)`, `vstore(view, i, v)` (bounds proven); `+ - * & | ^ ~ << >> >>>`, `vrotl`, `vlane`, `vshuffle`, `vcmpgt`, `vselect`, `as`.

### Platform builtins

Port-space registers want `inb`/`outb`, NOT `*p` (RAM). UEFI, interrupts: **<https://sond.dev/docs/builtins.md>**.

## Testing (MANDATORY: a program without tests does not build)

`sond build/run/test` REJECT a program unless its `test "..." { }` blocks exercise ≥80% of its functions' basic blocks.

`include "x86_64/linux/testing.snd"`, then `test "double works" { assert_eq(double(21), 42) }`. Each test runs in a FORKED child. `assert(cond)`, `assert_eq(a, e)`, `assert_ne(a, b)` abort on failure; only i64 values compare.

## SIMD vectors (full reference)

Design, lowering per ISA and measurements: `docs/perf-simd.md`.

**Types.** 128-bit: `u8x16`, `u16x8`, `i16x8`, `u32x4`, `u64x2` (x86-64 SSE4.2, AArch64 NEON).
256-bit: `u8x32`, `u16x16`, `i16x16`, `u32x8`, `u64x4` (x86-64 AVX2), usable only in a function
marked `#[target_feature(avx2)]` or in a program built with `--target-feature=avx2`. A vector is
a value: a `let`/`let mut` local, a parameter, a result, the value of an `if` with an `else`.
It cannot be stored in a global, a struct, an array, or compared with `==`.

**AVX2 dispatch.** A 256-bit value exists only inside avx2 functions, so they take and return
128-bit vectors or integers when called from the rest. A function without the feature calls an
avx2 one only inside
`if cpu_has_avx2() { .. }` (any conjunct of the condition), otherwise it is a compile error.
`cpu_has_avx2()` is 1 when CPUID reports AVX2 and the OS saves the YMM state, 0 otherwise
(always 0 on AArch64, where an avx2 function compiles to a trap stub).

```sond
#[target_feature(avx2)]
fn first8(w: u32[16]) -> i64 { vlane(u32x8_load(w, 0) + u32x8_load(w, 8), 0) }

fn first(w: u32[16]) -> i64 {
    if cpu_has_avx2() {
        first8(w)
    } else {
        vlane(u32x4_load(w, 0) + u32x4_load(w, 4), 0)
    }
}
```

**Construction and memory** (`T` is any vector type):
- `T(e0, e1, ..)`: one integer per lane, lane 0 first, each truncated to the lane width.
- `T_splat(x)`: every lane `x`.
- `T_load(view, i)`: the `T`-sized bytes from element `i` of a typed view (`u8[n]`, `u32[n]`,
  ...). `vstore(view, i, v)` writes them. The bounds checker proves the first and the last
  element of the access.

**Operators** (both operands of the same vector type):
- `+ - & | ^`, prefix `~` and `-`: lane-wise, wrapping. `*`: 16- and 32-bit lanes.
- `v << n`, `v >> n`, `v >>> n`: every lane by the same integer `n`. A literal `n` must be in
  `0..bits`. `>>` is arithmetic on `i16` lanes and logical on unsigned ones; `>>>` is always
  logical. No shifts on 8-bit lanes.
- `v as U`: reinterprets the bits as another vector type of the same width.

**Builtins** (literal arguments are marked `lit`):
- `vlane(v, lit k) -> i64`: lane `k`, zero-extended (sign-extended for `i16`).
  `vwith_lane(v, lit k, x)`: `v` with lane `k` replaced.
- `vrotl(v, lit n)` / `vrotr(v, lit n)`: rotate every 16-, 32- or 64-bit lane.
- `vshuffle(v, [lit, ..])`: lane `i` of the result is lane `p[i]` of `v`. On 256-bit vectors with
  8- or 16-bit lanes, an entry may not cross the 128-bit halves; `vperm128` moves halves.
- `vunpacklo(a, b)` / `vunpackhi(a, b)`: interleave the low / high lanes (per 128-bit half).
- `valignr(a, b, lit k)`: per 128-bit half, lane `i` of the result is lane `i + k` of the lanes
  of `b` followed by those of `a` (`k` from 0 to the lanes of a half).
- `vandnot(a, b)`: `~a & b`.
- `vmulhi(a, b)`: high 16 bits of each 16x16 product (signed for `i16x*`).
- `vmul_even(a, b)`: u32 lanes 0, 2, .. multiplied into full u64 lanes (`u32x4` -> `u64x2`).
- `vcmpeq(a, b)` / `vcmpgt(a, b)`: all-ones lanes where true, zero where false (signed or
  unsigned by the lane type). `vselect(m, a, b)`: bits of `a` where `m` is set, of `b` elsewhere.
- 256-bit only: `vperm128(a, b, lit i, lit j)` picks each 128-bit half from `{a.lo, a.hi, b.lo,
  b.hi}`; `vlo128(v)` / `vhi128(v)` give a half; `vcombine(lo, hi)` joins two 128-bit vectors.

**Calls.** Up to 8 vector parameters, passed in vector registers; with a vector anywhere in the
signature, at most 6 integer parameters.


## Conditional compilation (full reference)

A build can turn parts of a program on or off by name. A feature is **declared** once at the top
level, and any top-level item or `include`/`import` is **gated** with an attribute:

```sond
feature premium;                       // declare the feature (anywhere at the top level)

#[feature(premium)]                    // kept only when the feature is active
pub fn premium_secret() -> i64 { 42 }

#[feature(!premium)]                // kept only when it is NOT active
pub fn generic() -> i64 { 0 }

#[feature(premium)] include "premium.snd"   // same attribute gates an include/import
#[feature(!premium)] include "generic.snd"
```

Turn features on at the command line with `--feature=NAME`, repeatable:

```
sondc app.snd --feature=premium             # one feature
sondc app.snd --feature=a --feature=b      # several
```

- **What can be gated:** any top-level item (`fn`, `let` global, `struct`/`enum`/`port`, `use`,
  `extern`, `test`, `impl`) and any `include`/`import`. The attribute sits on the line before the
  item, or on the same line as an `include`/`import`.
- **Excluded before codegen, not stripped after.** A gated-out item is never parsed into the
  program and a gated-out `include` is never spliced, so neither its symbol nor its string literals
  reach the binary. Gating an `include` is how a program **alternates files**: include one
  implementation with a feature and another without it.
- **Negation:** `#[feature(!NAME)]` keeps the item only when `NAME` is **not** active.
- **Typo safety, both directions:** gating on a feature that no `feature NAME;` declares is a
  compile error, and `--feature=NAME` for a feature nothing declares is a compile error. Both name
  the offending feature.
- **Declarations are collected from the whole include tree**, so a feature declared in a library is
  usable in the program that includes it.
- A program that uses no features compiles exactly as before.

## Arithmetic intrinsics (full reference)

Each lowers to one machine instruction (or a short branch-free sequence), never a call, on
x86-64 and AArch64. They are total: no argument is invalid, so none creates a proof obligation,
and the result ranges below are known to the bounds and divisor checks (`t[popcount64(x)]` is
proven in bounds for a 65-element table; `100 / popcount64(x)` is refused, `x / (popcount64(x) + 1)`
is accepted). Their names are reserved: a function cannot be called `rotl64`.

| intrinsic | result | x86-64 | AArch64 |
|---|---|---|---|
| `mulhi_u64(a, b)` / `mulhi_i64(a, b)` | high 64 bits of the 128-bit product, unsigned / signed | `mulq` / `imulq` | `umulh` / `smulh` |
| `mullo_u64(a, b)` / `mullo_i64(a, b)` | low 64 bits of the product (same bits either way) | `imulq` | `mul` |
| `rotl64(x, n)` / `rotr64(x, n)` | rotate by `n mod 64`; keeps `x`'s type | `rolq` / `rorq` | `ror` |
| `rotl32(x, n)` / `rotr32(x, n)` | rotate the low 32 bits by `n mod 32`, zero-extended, in `[0, 2^32)` | `roll` / `rorl` | `ror w` |
| `bswap64(x)` / `bswap32(x)` / `bswap16(x)` | byte swap of the low 8 / 4 / 2 bytes, zero-extended | `bswapq` / `bswapl` / `rolw $8` | `rev` / `rev w` / `rev16` |
| `clz64(x)` / `ctz64(x)` | leading / trailing zero bits, 64 for `x == 0`, in `[0, 64]` | `bsrq` / `bsfq` + `cmovz` | `clz` / `rbit`+`clz` |
| `popcount64(x)` | set bits, in `[0, 64]` | `popcntq` | `cnt` + `addv` |
| `addc_u64(a, b, c)` | carry out of `a + b + (c != 0)`, 0 or 1 | `adcq` + `setc` | `adcs` + `cset` |
| `subb_u64(a, b, c)` | borrow out of `a - b - (c != 0)`, 0 or 1 | `sbbq` + `setc` | `sbcs` + `cset` |

A constant rotate amount is an immediate (`rotl64(x, 13)` is `rolq $13`). The sum and difference
themselves are the ordinary wrapping `a + b + c` / `a - b - c`: a multi-word add is
`s = a + b + c` then `c = addc_u64(a, b, c)`. `clz64`/`ctz64` deliberately avoid `lzcnt`/`tzcnt`,
which a CPU without ABM/BMI1 (every Intel before Haswell) decodes as `bsr`/`bsf` and so returns a
different number without faulting. `popcnt` needs x86-64-v2 (any x86-64 CPU since 2008).

## Processes: `fork(...) { ... }`

A process forks only through a block. The child runs the block and exits at its end; the parent
gets a `proc` and must consume it.

```sond
let child = fork(conn) {        // the child keeps ONLY `conn` (and the standard streams)
    serve(conn)
}                               // the child exits here: status 0
let status = wait(child)        // the child's exit status, or -errno if the fork failed
// or: detach(child)            // no zombie is left; the child runs on, orphaned
```

- The parentheses list every local the body may use. A local it mentions and the list does not
  name is a compile error. A listed descriptor stays open in the child; every other descriptor from 3
  up is closed in the child before the body runs.
- `return e` in the body exits the child with status `e`. A `break` or `continue` that would leave
  the block exits the child too. The child never runs the parent's code after the block.
- `proc` is not an integer. Each proc is consumed exactly once on every path by `wait` or
  `detach`, and both must not be mixed for the same fork. Leaving it open at a `return`, a `break`,
  or the end of a function is an error. A proc cannot be passed to a function or returned from one,
  so a function that forks also waits or detaches.
- A fork is refused while a `spawn` or `par` thread may be running, in the function or through a
  callee. Join the threads first.
- A fork that cannot start (for example `RLIMIT_NPROC` reached) gives a proc that `wait` reports as
  the negative errno; the body never runs. `detach` reports it the same way.
- `syscall(SYS_fork)`, `SYS_vfork` and `SYS_clone` compile, and so does a `fork(...)` block, but each
  one prints a compile-time warning that names the function and the line and says to use `spawn` or
  `par` instead. The compiler-injected `sond test` harness does not warn.
- Implementation: `compiler/src/fork.rs`, tested by `compiler/tests/fork_block.rs`. The block is
  lowered to ordinary Sond before any other pass, and only for the x86_64 Linux host target.
- Holes, stated plainly: a listed value is kept open only if it is below 65536, so a descriptor
  number above that stays under the sweep; the child cannot tell whether a listed integer is a
  descriptor (the sweep keeps every listed integer number open); `detach` costs one extra fork.


## Lambdas and callbacks (RFC-0030)

A lambda is `fn(x: T) -> R => expr` or `fn(x: T) -> R { block }`; a function type is `fn(A, B) -> R`
(`fn(A)` with no result). Every form below passes a callback:

```sond
fn apply(xs: i32[], f: fn(i32) -> i32) -> i32 {   // a parameter of function type, called as f(x)
    let mut s: i32 = 0
    for x in xs {
        s = s + f(x)
    }
    s
}
fn double(x: i32) -> i32 { x * 2 }
fn pick(twice: bool) -> fn(i32) -> i32 {          // a function returned by a function
    if twice {
        return double
    }
    return double
}
fn tripler() -> fn(i32) -> i32 {
    return fn(x: i32) -> i32 => x * 3              // a lambda returned (it captures nothing)
}
struct Op { f: fn(i32) -> i32, k: i32 }            // a field of function type
type Unary = fn(i32) -> i32                        // an alias, for arrays: `Unary[2]`

fn main() -> i64 {
    let a: i32[3] = {1, 2, 3}
    let k: i32 = 10
    let r1 = apply(a[0:3], fn(x: i32) -> i32 { x * 2 })    // inline lambda
    let r2 = apply(a[0:3], fn(x: i32) -> i32 => x + k)     // inline, reads the caller's `k`
    let add_k = fn(x: i32) -> i32 => x + k                 // a lambda bound to a local
    let r3 = apply(a[0:3], add_k) + apply(a[0:3], double)  // ... and a named function
    let g = pick(true)
    let r4 = apply(a[0:3], g) + g(20) + tripler()(1)
    let o = Op { f: double, k: 4 }
    let r5 = o.f(o.k)
    let ops: Unary[2] = {double, double}
    let r6 = ops[1](5)
    0
}
```

- A callback known where it is passed (a lambda, a lambda's name, a function's name, a callback
  parameter passed on) specializes the callee: a direct call, and the lambda may capture the
  caller's locals by value (`let mut` assigned later: E3001; assigning to a capture: E3002).
- A callback returned, stored in a field or an array, or held in a `let mut` is a FUNCTION VALUE:
  a closed set of the program's functions of that signature, called directly through a generated
  dispatcher (no code pointer). It is called, passed where the same function type is expected,
  returned or stored; it is not a number (E3006).
- A slot that holds a function is proven set before use (E3008, names the slot and the fix): after
  `let ops: Unary[2]`, `let o: Op` or `let h: Unary`, the same block must assign each slot
  (`ops[0] = double`, `o.f = inc`) before it is called or the whole value is handed on; an
  assignment inside an `if` or a loop does not count. A struct literal gives every function field.
- Signatures must match exactly; E3006 shows both (`.. is a `fn(i32) -> i32`, and `add` is a
  `fn(i32, i32) -> i32``). A lambda's untyped parameter takes its type from the parameter it is
  passed for; a `let` of a lambda writes its parameter types (E3004).
- A lambda that escapes (returned, stored) may NOT capture: E3007 names the captured variable. Pass
  it as a parameter instead. A channel cannot hold a function value (E3003).
- A module-level binding may hold a function value or a table of them, given where it is declared
  as a function's name or a lambda (`let TWICE: Unary = double`, `let OPS: Unary[2] = {double,
  inc}`, `let mut CUR: Unary = double`); no value is E3008, a computed one (a call) is E3003. A
  table is only indexed (`OPS[i](x)`); handing it on whole is E3003.
- Free, races and effects see through callbacks: a callback that frees a pointer takes it from the
  caller; through a function value the analyses take every candidate into account (conservative).

## How programs are compiled (for reference)

```
sondc prog.snd                        # hosted ELF; entry main, value = exit code
sondc prog.snd --freestanding         # static libc-free ELF /init; entry main
sondc prog.snd --uefi -o BOOTX64.EFI  # PE32+ EFI app; entry efi_main
sondc prog.snd --shared -o libNAME.so # C-ABI .so; pub fn exported (C/Go/Rust/Python)
```

No inlining and no loop unrolling: every call is emitted as a call and every loop as written.
Inlining, unrolling, `#[inline]`/`#[unroll(N)]` and `--explain=opt` are designed in RFC-0033
(accepted, not implemented).

## Binary obfuscation (anti-piracy)

Off by default: with none of these flags the build is **byte-for-byte identical** to before. They
are composable, and `--obfuscate[=level]` is an umbrella (level 1 = `--strip` + `--encrypt-strings`
+ `--rename-internal`; level 2 also adds `--flatten`). Obfuscated builds skip the compile cache.

```
sondc lib.snd --shared --strip            # drop the internal/debug symbol table
sondc lib.snd --shared --encrypt-strings  # store string literals encrypted, decrypt at runtime
sondc lib.snd --shared --rename-internal  # internal symbol names made meaningless
sondc lib.snd --shared --flatten          # basic control-flow obfuscation (see below)
sondc lib.snd --shared --obfuscate=2      # all of the above
```

**Hard invariant (never broken): a shared library's exported `pub fn` keep their names.** Every
transform touches internals only: the exported C-ABI symbols stay in `.dynsym` by name, so a host
(C/Go/Rust/Python) still links against them. `compiler/tests/obfuscation.rs` builds a `.so` with 57
exported `api_op_*` functions under full obfuscation and asserts `nm -D` still lists every one.

- **`--strip`**: passes `-Wl,--strip-all` on a final link (executable / `.so` / freestanding),
  which removes `.symtab`/`.strtab` but keeps `.dynsym`, so exported `pub fn` survive while internal
  and local names disappear. A relocatable `--object` is `strip --strip-unneeded` instead (keeps the
  globals a linker still needs).
- **`--encrypt-strings`**: string literals are stored encrypted in writable `.data` (a per-build
  rotating XOR, `key + i*step mod 256`) and decrypted in place at runtime by a guarded,
  register-preserving routine called at every function entry, so a literal is always plaintext
  before any code reads it. Output is identical; the plaintext never appears in the file. (ELF
  targets only; UEFI UTF-16 strings are not encrypted.)
- **`--rename-internal`**: internal (non-exported) function symbols are rewritten to meaningless
  per-build names, consistently at every reference, by whole-identifier substitution on the finished
  assembly. Exported `pub fn` (and the C entry / `sond_*` runtime symbols) are never renamed.
  Internal *data* globals are not renamed (they are removed by `--strip`, and the C ABI never names
  them).
- **`--flatten`**: a **basic** control-flow obfuscation, NOT full CFG flattening. It inserts, at
  each function entry, an **opaque predicate** (`n*(n+1)` is always even, so the guard is always
  taken) followed by an unreachable `ud2`: a linear-sweep disassembler decodes the `ud2` as the
  fall-through and derails on the real prologue, hiding the true entry. What it does **not** do:
  there is no dispatcher, basic blocks are not split or scrambled into a switch, and the real
  control flow between blocks is unchanged; a data-flow-aware decompiler can still recover the CFG.
  It is a cheap first layer, not a full flattener.


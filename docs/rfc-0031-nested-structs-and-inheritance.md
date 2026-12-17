# RFC-0031: nested structs and struct inheritance

Status: IMPLEMENTED. Nested structs (`compiler/src/desugar.rs`, `compiler/tests/nested_structs.rs`), single and
multiple inheritance (`compiler/src/inherit.rs` checks, lowering in `desugar.rs`), extension of the
methods of a struct written in another file (`compiler/src/extend.rs`, `compiler/tests/extend_methods.rs`),
and arrays of structs (section 8, `compiler/tests/struct_arrays.rs`). Decided points are in section 6.

## 1. Nested structs

A field whose type is another struct holds that struct's words inline:

```
struct Point { x: i64, y: i64 }
struct Line  { a: Point, b: Point, w: i64 }     // 5 words: a.x a.y b.x b.y w
```

- Size and offsets: the size of `Line` is the sum of its fields, an inline struct counting its own
  size. `l.b` is the address of the second `Point` inside `l`, so `l.b.y` is word 3 of `l`.
- Read and write: `l.b.y`, `l.b.y = 9`, to any depth. No allocation and no pointer: the inner struct
  is part of the outer one, so it lives and dies with it (stack, arena or heap, wherever `l` is).
- Literal: `Line { a: Point { x: 1, y: 2 }, b: Point { x: 4, y: 6 }, w: 7 }`, nested literals to any depth.
- Whole value: `l.b = p` and `l.a = Point { .. }` copy the words of the value into the field;
  `let t = l.b` copies them into a new local. A copy never aliases the original.
- A struct cannot contain itself by value (it would have no finite size); use `*Line` for that.
- A `*Point` field stays a pointer, as today: `by value` versus `by pointer` is the type the field has.

## 2. What a nested struct is not

There is no hidden indirection: passing `l` to a function passes its base address, as any struct, and
the callee sees the nested words in place. A nested field is never a slice of its own: slices keep
their two-word `ptr, len` form.

## 3. Inheritance

A struct may extend another one:

```
struct Shape  { id: i64 }
impl Shape { fn describe(s: *Shape) -> i64 { s.id } }

struct Circle: Shape { r: i64 }
```

- `Circle` starts with the words of `Shape` (the parent is its first inline field, named `Shape`), so
  the address of a `Circle` is also the address of a `Shape` and `c.id` reads the parent's field
  directly, as if it were declared in `Circle`.
- A method of the parent is a method of the child: `c.describe()` finds `Circle_describe` first, and if
  it is not there, `Shape_describe`, and so on up the chain. The call passes the same address, which is a
  valid `*Shape`. No table, no run-time lookup: the choice is made at compile time.
- A child may define a method with the parent's name: that one wins for the child (the parent's stays
  for the parent). The parent's own code keeps calling the parent's method.
- Fields are not shadowed: a child cannot redeclare a field of its parent (error).
- A child is accepted where a `*Parent` is expected (the same address), never the other way round.
- Several parents: `struct Duck: Walker, Swimmer { .. }`. Each parent is stored inline, in the order
  written, so the first parent starts at word 0 and the others after it. The fields and the methods of
  all of them are the child's. A `Duck` passed where a `*Swimmer` is expected carries the address of
  its `Swimmer` part (not of the whole value), which the compiler computes.
- Conflicts are compile errors, never a silent pick:
  - two parents providing a method of the same name (through any depth) and the child not defining it:
    the error names the child, the method and both parents; defining the method in the child settles it;
  - two ancestors declaring a field of the same name;
  - one ancestor reached through two parents (the diamond): the child would hold two copies of it;
  - a parent that is not declared, or a cycle.
- Chains are fine (`A: B`, `B: C`); the nearest definition up the chain wins.

## 4. Extending the methods of an existing struct

Methods are free functions named `Type_method`, so a method can be added to a struct declared in
another file, including a library, without touching its source:

```
include "geometry.snd"        // declares `pub struct Shape` and its methods
impl Shape { pub fn twice(self: *Shape) -> i64 { self.id * 2 } }      // a new method of Shape
impl Shape { pub fn describe(self: *Shape) -> i64 { 0 } }             // replaces the library's describe
```

Decided: no `override` keyword; writing a method of the same name
in another file replaces it.

- Allowed on any `pub struct`. A struct that is not `pub` cannot be extended from another file (error naming
  the struct and its file).
- A method of the same name written in another file REPLACES the one of the struct's file, for the whole
  program: the library's own calls reach the new body too.
- Closing: `const struct Shape { .. }` and `const fn describe(..)` (also `pub const struct`, `pub const fn`)
  close the struct, or the single method, to OTHER files. In the file that declares it, `const` changes
  nothing: it can still be extended, replaced and inherited there (composition, a child that adds to it).
  Outside that file those are refused with an error naming the declaration and its file.
- Two other files replacing the same method conflict: error naming both files.

Implemented in `compiler/src/extend.rs` (runs on the whole program before the other checks, using the
file each declaration was written in), parsing of `const` in `parser/mod.rs`, tests in
`compiler/tests/extend_methods.rs`.

## 5. Why this shape

It is the cheapest form that keeps Sond's rules: the layout is the one nested structs already give
(parent first), method resolution is the existing `Type_method` mangling plus a walk up the parent
chain, and nothing is dynamic, so the prover and the race checker see plain direct calls.

## 6. Decided points

1. Syntax of the parent: `struct Circle: Shape { .. }` (colon), also `struct Duck: Walker, Swimmer`.
2. Marks: no `override`; a method of the same name in another file replaces; `const struct` / `const fn`
   close to other files.

Still open: whether a method call on a pointer to the parent type may reach a child's override (it cannot in
this design: no dynamic dispatch; a separate RFC about `port` if wanted), and the spelling `impl Shape`
(methods are the free functions `Shape_describe`; `impl X for Y` is the port form of RFC-0014).

## 7. Tests

`compiler/tests/nested_structs.rs`: read, write in place, callee mutation, whole-value assignment,
three levels deep, layout; inheritance: fields, methods, override, chains, upcast, several parents,
the four compile errors. `compiler/tests/extend_methods.rs` (section 4, none ignored): a method added
from another file, a replacement seen by every caller, a non-`pub` struct refused, `const struct` closed
to other files but not to its own, a `const fn` that cannot be replaced, and two files replacing the same
method.

## 8. Arrays of structs

An array of structs holds its elements one after the other, each the size of the struct, with no
padding between them:

```
struct Point { x: i64, y: i64 }                  // a Point is 16 bytes: 2 words
let a: Point[3]                                  // 48 bytes, zeroed: a[0].x a[0].y a[1].x ...
```

- Layout: element `i` starts `i` times the size of `S` bytes after element 0. That size is the
  struct's own from section 1: one 8-byte word per field (`i8` to `i64`, `bool` and `f64` alike), two for
  a slice field, the inline words of a nested struct. Every field is word aligned, so every element
  is too; no field is ever padded.
- Where it lives: `let a: S[n]` on the stack (`n` a number), a module-level `let mut G: S[n]` (in
  `.data`), a slice `S[]` (a parameter, a sub-slice `a[lo:hi]`, an `S[n]` passed where an `S[]` is
  expected, or `let s: S[] = heap_alloc(bytes)`, whose length is `bytes` divided by the size of
  `S`). A struct that keeps the elements of another holds them as a slice field (`slots: Slot[]`).
- An element is a place: `a[i].x = v`, `a[i].p.q = v` (a nested struct), `a[i].s[j] = v` (a slice
  field), `a[i] = p` and `a[i] = S { .. }` (its words copied). `a[i]` read as a value is the
  element's address, as a struct local is: `f(a[i])` passes it (to `p: S` or `p: *S`),
  `let e: *S = a[i]` points at it, and `let t = a[i]` copies its words into a new local.
- Bounds: an index into `S[n]` is proven in `[0, n)` and an index into `S[]` in `[0, s.len)`, as for
  any view or slice; a constant index outside is a compile error.
- A `*S` points at one struct and carries no length, so `p[i]` on it (a parameter, a local or a
  field) cannot be checked: a normal file refuses it (E2501) and names the `S[]` to take instead.
  A file declared `unsafe` may index it inside `unsafe { .. }`, unchecked, by whole elements as
  above.

# RFC-0029: generics

Status: IMPLEMENTED for functions, structs and enums (enum constructors take their type from where the value goes, E2906 when nothing says it; `compiler/src/generics.rs`: monomorphization `name__T1_T2`, inference, explicit `f<T>(x)`, `where T: Ordered|Number|Integer|Float|Equatable|Copy|Amount`, E2901 uninferable, E2902 bound broken, E2904 arity, E2905 runaway instantiation; `compiler/tests/generics.rs`). Also done: generic `impl<T>` (`a_generic_impl_makes_its_methods_for_each_instance_of_the_struct`), the inline bound `fn max<T: Ordered>` (parsed by `parse_type_params`), and the stdlib `Option<T>` (`lib/any/option.snd`), `Vec<T>` (`lib/x86_64/linux/vec.snd`) and `HashMap<K,V>` for scalar keys (`lib/x86_64/linux/hashmap.snd`), each with its `_test.snd`. E2903 (`compiler/src/generic_bounds.rs`): every generic body, of a function or of a generic `impl<T: Bound>`, is typed against its constraints before any instantiation, so an operator, a cast, a field, a condition, a call to another generic or a concrete numeric parameter that the bounds do not grant is refused at the definition even when nothing instantiates it; `hashmap.snd` says `K: Integer` where it hashes keys. Not yet: constraints from author interfaces (section 4), a test for E2905, a generic `HashMap` with text keys (they stay in `map.snd`). Was PROPOSED

## 1. Why

RFC-0001 reserves `<type_params>` in the grammar and RFC-0020 lists "Generics (`Vec<T>`,
`HashMap<K,V>`, `Option<T>`, `Box<T>`)" as the first gap of the self-hosted compiler. Today every
container is written once per element type (`vec.snd`, `map.snd` keyed by `u8[]` or `i64`), which
is the C answer: copy the file or cast to a word. Generics remove that, and give `Option<T>` the
RFC-0002 promise ("the compiler requires handling the empty case") without a nil.

## 2. Surface

```
struct Vec<T> { items: T[], len: i64 }

fn push<T>(v: *Vec<T>, x: T) { ... }
fn first<T>(v: Vec<T>) -> Option<T> { ... }

enum Option<T> { Some(T), None }

let v: Vec<i64>
push(v, 7)                         // T inferred from the arguments
let w = Vec<u8>.new()              // explicit when nothing infers it
```

- Type parameters follow the name in angle brackets on `fn`, `struct`, `enum` and `impl`.
- Inference: a call's type arguments come from its argument types; when they do not determine
  every parameter the call spells them (`f<i64>(x)`). The `<` ambiguity of RFC-0001 section on
  open questions is resolved in a type position only: in an expression `f<i64>(x)` is a generic
  call only when the closing `>` is followed by `(`.
- Lambdas (`lmbd_anon_<n>`, the lambda lifting) are generic exactly as the function
  they are lifted to.

## 3. Meaning: monomorphization, nothing at run time

Each distinct set of type arguments produces its own copy of the function or type, named
`name__T1_T2` (`push__i64`). There is no boxing, no dictionary, no run-time type information:
the generated code is what the author would have written by hand. Two consequences the design
rules require:

- **Bounds and overflow proofs stay exact**: each copy is checked with its concrete types, so the
  prover sees `u8` and `i64` where they are, not an abstract `T`.
- **No cost for unused generics**: a generic definition that no one instantiates produces no code
  and is not code-generated (it is still parsed and its declarations checked).

## 4. Constraints on `T`

A bare `T` may be only moved (assigned, passed, returned, stored). To do more it names what it
needs with a `where` clause in the style Sond already has for refinements:

```
fn max<T>(a: T, b: T) -> T where T: Ordered { if a > b { a } else { b } }
fn sum<T>(xs: T[]) -> T where T: Number { ... }
```

- `where T: Name` takes a **trait-like set of operations** that Sond already knows how to name:
  built-in sets `Number` (the integer and float scalars), `Integer`, `Float`, `Ordered`
  (`< <= > >=`), `Equatable` (`== !=`), `Copy` (one word or small, no pointer ownership), and
  any `port` (RFC-0014) interface the author declares.
- A constraint is checked at the definition (the body may only use what the constraint grants) and
  at each instantiation (the type argument satisfies it). The error names both.
- Money (RFC-0022): `money<EUR>` is a type argument like any other, and a `Number` constraint does
  NOT accept it (currencies never meet by accident); a generic over amounts says `where T: Amount`.

## 4.1 `where` already means something else

`let y: T where P = value` and `type X = Y where P` (RFC-0012, RFC-0015) use `where` for a refinement predicate on a value. A constraint on a type parameter sits in the function head, before the body brace, and names a type (`where T: Ordered`); a refinement names a value and has no `:` after a type variable. The parser decides by that colon. To remove any doubt the constraint may also be written inline: `fn max<T: Ordered>(a: T, b: T) -> T`.

## 5. Interactions

- **Pointers (RFC-0026)**: `*T` with `T` a type parameter is a pointer to one value of the
  instantiated type; the "a pointer must be justified" rule applies per instantiation. A generic
  function with a scalar `*T` is allowed only in an `unsafe` file for the same reason a `*i64` is.
- **Multiple results (RFC-0027)**: `-> (T, i64)` works, each copy having its own ABI.
- **Races (RFC-0010)**: a generic called from `spawn` is checked per instantiation.
- **Const generics** (`u8[N]` with `N` a parameter) are the second step, not this RFC: fixed
  views already take a length parameter by name.

## 6. Errors

- E2901 a type argument cannot be inferred (names the parameter and shows the explicit call).
- E2902 a type argument violates its `where` constraint.
- E2903 the body uses an operation its constraints do not grant.
- E2904 wrong number of type arguments.
- E2905 a generic cycle that does not terminate (`f<T>` calls `f<Vec<T>>`): the instantiation
  depth limit (64) is reached; the error prints the chain.

## 7. Implementation order (TDD, tests first)

1. Parser: `<T, U>` lists on `fn`, `struct`, `enum`, `impl`; type arguments in types and calls.
2. AST: `type_params: Vec<TypeParam>` on the definitions; `Type::Generic(name, args)` and a
   parameter reference.
3. Instantiation pass (new `generics.rs`): collect instantiations by walking from the entry
   points, substitute, emit the monomorphized copies with mangled names, then hand the program to
   the existing passes as if it had been written by hand. Everything after it sees no generics.
4. Constraints and their errors.
5. `Option<T>`, `Vec<T>`, `HashMap<K,V>` in the standard library, then migrate `vec.snd`/`map.snd`
   users and the self-hosted compiler's containers.
6. Docs.

## 8. Open

- Whether constraints are declared by the language (`Number`, `Ordered`...) only, or authors can
  define their own with `port`.
- Variance and generic `impl` blocks over `T` with different constraints.
- Naming of the mangled copies in debug symbols (RFC-0016).

## Implementation state

`size_of<T>()` gives the bytes of one element of T. The stdlib `Vec<T>` (lib/x86_64/linux/vec.snd) replaces the word-only `Vec`: `vec_new<i64>()`, `*Vec<i64>`, `vec_push`, `vec_get`, `vec_set`, `vec_pop`, `vec_remove`, `vec_len`. It works for scalar elements (`i64`, `u8`, ...). `Vec<*T>` works since RFC-0028 section 8 (a slice of pointers is a slice of words); the ledger and the lexer keep real pointers. Lambdas are lifted before generics are instantiated, so a lifted lambda can name `*Vec<i64>`. `HashMap<K,V>` is written for scalar keys and values (`lib/x86_64/linux/hashmap.snd`: `hashmap_new/put/get/has/remove/len`, open addressing, checked access, 100% covered); text keys stay in `map.snd` (`map_set/get/has/delete` on a `u8[]` key, SipHash-2-4, insertion order), because a generic `K[]` of slices has no element width and a key compared by `==` would compare addresses; pointer values work since RFC-0028 section 8 (`HashMap<i64, *T>`, tested in `hashmap_test.snd`); a pointer as a KEY is not offered: hashing it needs its address as an integer, which the language no longer lets a program read. The soundness hole found on the way, `let w: i64[] = heap_alloc(64)` giving a slice of 64 (bytes) instead of 8 words, is closed by `compiler/src/heap_slice.rs`: the binding is rewritten so the length counts elements.

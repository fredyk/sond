# RFC-0020: Self-hosting, the Sond compiler written in Sond

| Field       | Value |
|-------------|-------|
| RFC         | 0020 |
| Status      | Phase 0 done and the lexer module ported (token dump with LINE:COL, 0 differences on the corpus); the rest of the plan is open |
| Date        | 2026-12-11 |
| Authors     | Jhon Magdalena Vila |
| Motivation  | The goal: the Sond compiler is written in Sond; once it is, the Rust implementation is deleted. |
| Related     | RFC-0000 (vision), RFC-0013 (dynamic memory), `docs/implemented-language-surface.md`, `lib/compiler/` |

## 1. Goal, and the one rule

The compiler that builds Sond is written in Sond, and the Rust sources under `compiler/` are
deleted. The rule that governs every step: **deleting Rust must never leave the project
unbuildable or quietly change what it compiles.** Deletion is therefore the last step, behind a
verification that is mechanical (section 4), and the Rust compiler stays the oracle until then.

Targets, in order: x86-64 Linux first (it builds the compiler itself), then aarch64, pic16 and
Windows (with UEFI riding on the Windows PE path).

## 2. What is being ported

Measured at the start of Phase 0 (lines of production code before the first `#[cfg(test)]`; tests are
counted apart because they are not ported line by line, section 5 replaces most of them):

| Module (compiler/src) | Prod lines | Depends on | Phase |
|---|---:|---|---|
| token.rs | 279 | - | A front end |
| lexer.rs | 532 | token | A |
| ast.rs | 431 | - | A |
| parser/mod.rs, expr.rs, utf8.rs | 2,492 | ast, token | A |
| resolve.rs (include/import splice, features, spans) | 1,490 | lexer, token, scratch | A |
| ports.rs | 197 | ast | A |
| testing.rs (harness synthesis) | 318 | ast | A |
| typeck.rs | 254 | ast | B checks |
| ptrcheck.rs | 1,151 | ast | B |
| intrinsics.rs | 75 | ast | B |
| check.rs (bounds, overflow, escape, shadowing, structs, ...) | 4,507 | ast, desugar, verify | B |
| vector.rs (SIMD types, target features) | 1,242 | ast, check | B |
| desugar.rs | 1,943 | ast | B |
| lib.rs (`lower_program`, feature flags) | 192 | all of B | B |
| verify.rs (the contract prover) | 3,050 | ast, desugar | B |
| eval.rs, decimal.rs | 399 | ast | B |
| codegen/mod.rs, expr.rs, builtins.rs, runtime.rs, intrinsics.rs | 5,951 | ast, check | C x86-64 |
| codegen/regalloc.rs, vecalloc.rs, vector.rs | 3,457 | - | C |
| main.rs (sondc driver), bin/sond.rs (sond tool) | 1,521 | everything | D driver |
| header.rs, scratch.rs, deps.rs, sha256.rs | 970 | ast | D |
| debug_agent.rs, debug_symtab.rs | 501 | codegen | D |
| codegen/aarch64.rs, neon.rs | 1,691 | codegen | E aarch64 |
| codegen/pic16.rs | 984 | codegen | E pic16 |
| (Windows and UEFI emitters live in codegen/mod.rs) | - | codegen | E windows |
| **Total** | **33,309** | | |

Tests: 8,898 lines in dedicated test files plus about 13,000 inline (`check.rs` alone carries
6,480). The whole tree, tests included, is 55,049 lines in total.

### 2.1 Module order

Order by dependency, each step closed by its own differential (section 5) before the next opens:

1. **Lexer completion** (`lib/compiler/token.snd`, `lexer.snd`): exists, but behind the Rust
   lexer (no positions, no `spawn`/`par`/`graph`/`use`, no `!`, `#`, `;`, `~~`, no Unicode
   identifiers, unknown characters silently dropped, `true` and `false` indistinguishable).
   Closed by the token dump (6.1) over the whole corpus.
2. **AST + parser** (`ast.snd`, `parser.snd`): closed by the AST dump (6.2) over the spliced
   corpus.
3. **Resolver** (include splicing, features, spans): closed by comparing the spliced text.
4. **Checks and desugaring** (typeck, ptrcheck, check, vector, desugar, lower_program): closed by
   the diagnostics column of the corpus differential (every file that the Rust compiler refuses
   must be refused with the same message) and by the dump of the lowered AST.
5. **Prover** (verify, eval, decimal): closed by the corpus differential's diagnostics.
6. **x86-64 codegen** (mod, expr, builtins, runtime, regalloc, vector, vecalloc): closed by the
   assembly column of the corpus differential, byte for byte.
7. **Driver** (`sondc` arguments, the cache, the `cc` call, `sond test/build/run`, header,
   scratch, deps, debug agent): closed by the whole test suite run with the Sond binaries.
8. **Bootstrap fixpoint and deletion** (section 4).
9. **Other targets**: aarch64 (+NEON), pic16, Windows/UEFI, each closed by the corpus
   differential with that target's flag.

Steps 1 to 3 can be worked in parallel with the language work of section 3; step 4 cannot start
before the items marked P1 there are done.

## 3. What Sond needs first

What the Rust compiler leans on, what Sond has today, and what is missing. The port writes Sond
as it is; an item becomes language or library work only when the workaround costs correctness.

| Rust feature the compiler uses | Sond today | Gap | Priority |
|---|---|---|---|
| Enums with data (`Expr`, `Stmt`, `Type`, `Token`: recursive, several fields per variant) | `enum` with at most one payload per variant, lowered to `{tag, payload}`; no recursion | Recursive multi-field sum types. Workaround: tagged node records `*Node { kind, a, b, c, d }` with kind constants; correct but every field access is unchecked against the kind | P2 |
| Pattern matching (`match` on variants, nested patterns, guards) | `match` on one enum's tags with a binding | Match on integer constants, nested patterns. Workaround: `if` chains on kind constants | P3 |
| Generics (`Vec<T>`, `HashMap<K,V>`, `Option<T>`, `Box<T>`) | none | A typed growable vector of `*T` (or of structs). Today `vec.snd` holds i64 words and a pointer goes in with `int_from_ptr` and comes out with `ptr_from_int`: the one bridge the pointer rule wants rare becomes the most frequent line of the compiler | **P1** |
| Hash maps (`HashMap`, `HashSet`, thousands of lookups per compile) | `lib/x86_64/linux/map.snd` (SipHash, `u8[]` or i64 keys, i64 values), merged | Values are i64 only (same bridge as above) | P1 (with generics) |
| Growable vectors | `vec.snd`, i64 words over `u8[]` | `word_get`/`word_set` assemble a word byte by byte (8 loop turns per access); the compiler does millions of these. Needs an `i64[]` view over a heap slice or a word-wide typed access | **P1** (speed) |
| Strings (`String`, `format!`, `to_string`, comparison, slicing, `contains`) | `bytes.snd` (`*Bytes`, push, append, append_int, equality, slice) | Formatting helpers (`bytes_append_hex`, signed ints, padding), comparison against a literal, a literal as `u8[]`. All library | P2 |
| Error handling (`Result`, `?`, `panic!` caught by `catch_unwind` for positioned parse errors) | none: no exceptions, no `?` | The port threads an error record through a context (`*Ctx { failed, line, col, msg }`) and every caller checks it. A `?`-like propagation operator would remove a class of "forgot to check" bugs | P2 |
| File IO (read sources, write `.s`, the cache, `create_dir_all`, `exists`, directory walk for `sond test DIR`) | `io.snd`, still on raw integers: it does not compile under the pointer rule (`splice_pump`) | Port `io.snd` to `u8[]`/`fd`; add `stat`, `mkdir -p`, `getdents64` | **P1** |
| Process exec (`cc`, `x86_64-w64-mingw32-gcc`, `gpasm`, `strip`; `sond` runs `sondc` and the test binary with a deadline and a process group) | `proc.snd`, raw integers, does not compile | `fork`/`execve`/`wait4` over typed argv, `PATH` lookup, `setpgid`, `kill`, a deadline | **P1** |
| Environment and arguments (`HOME`, `SONDC_AARCH64_CC`, argv) | `argc()`/`argv(i)`/`envp(i)` builtins, `env.snd` | Fine | - |
| Decimal to f64 (`s.parse::<f64>()` for `Decimal` literals, correctly rounded) | none | A correctly rounded decimal-to-double (Eisel-Lemire with a big-integer fallback), or emit the decimal text to the assembler and let `as` round it (`.double`) | P2 |
| Sorting, dedup (deterministic output order) | none | `vec_sort` on i64 and on byte strings | P2 |
| i128 / u64 arithmetic in the prover (Fourier-Motzkin coefficients, overflow checks) | `mulhi_*`, `addc_u64`, `subb_u64` | A small fixed-width 128-bit helper library | P3 |
| Closures and iterator chains | none | Written as loops; no language work | - |
| More than 6 parameters | refused | Context structs; no language work | - |
| A large program in one arena | arena per thread, no free | Peak memory of a whole-corpus compile has to be measured; may need per-phase arenas (RFC-0013) | P2 |
| Coverage gate (80% of basic blocks) | enforced | Every Sond module of the compiler needs its own `_test.snd` that reaches 80% | - |

**Prioritised list of language and library work** (P1 blocks step 4 of 2.1):

1. P1: migrate `heap`, `vec`, `bytes`, `map` to typed memory (done)
   and then `io.snd`, `proc.snd`, `env.snd`, `fd.snd` users: 87 of 106 stdlib test files were red
   at the time of measurement because the libraries under them still pass integers as pointers.
2. P1: a typed growable vector of pointers (generic `Vec<*T>`, or a `*T[]` slice the heap can
   grow), so that the AST, the symbol tables and the token stream carry types.
3. P1: word-wide access to a heap slice (`i64[]` view over `heap_alloc`), for speed.
4. P1: fix the open compiler bugs that the port will hit daily (section 8).
5. P2: recursive sum types with several fields (AST nodes) and `match` over them.
6. P2: an error-propagation operator, or at least a checked "must use" result.
7. P2: string formatting helpers, sorting, decimal-to-double.
8. P3: integer `match`, 128-bit helpers.

## 4. Bootstrap and deletion protocol

### 4.1 Stage names

- **stage0**: a pinned `sondc` binary, never rebuilt by the build; the seed that makes a tree
  with no Rust buildable.
- **stage1**: the Sond compiler (`lib/compiler/sondc.snd` and what it includes) compiled by the
  Rust `sondc`.
- **stage2**: the same sources compiled by stage1.
- **stage3**: the same sources compiled by stage2.

### 4.2 The pinned stage0

Committing a binary to the tree grows every clone forever, so stage0 is a **release asset**: the
release `stage0-<commit>` carries `sondc-x86_64-linux` built by stage2 of that commit, and the
tree carries only `bootstrap/stage0.sha256` (the file's SHA-256) and `bootstrap/fetch-stage0.sh`
(download, check the hash, refuse on mismatch). A mirror copy lives in the project's release
directory (`tools/release-dir.sh`), so the seed does not depend on a single host. The binary is
static (`--freestanding` link, no libc) so it runs on any x86-64 Linux. Until deletion, stage0
is the Rust `sondc` of the `rust-final` tag, so the first seed is reproducible from source.

### 4.3 The gate that allows deletion

All of these, on one commit, run in CI by `ci/selfhost.sh`:

1. **Fixpoint**: stage1 builds stage2, stage2 builds stage3, and `cmp stage2 stage3` is equal,
   byte for byte (the assembly, and the linked binary with the same `cc`).
2. **Corpus equivalence**: `ci/sondc-diff.sh <rust sondc> <stage2>` over `lib/ examples/ tests/`
   reports `differ=0`, in both modes (`plain` and `test`), for x86-64. The same with
   `--target aarch64`, `--pic16` and `--windows` before the Rust emitters for those targets are deleted.
3. **Test suite**: every `_test.snd` of the stdlib, every example gate and the compiler's own
   behaviour cases (the `compiler/tests/*.rs` cases rewritten as Sond gates or as corpus files
   with expected output) pass with stage2 as `sondc` and the Sond `sond` as the driver.
4. **Determinism of the oracle**: the Rust `sondc` against a copy of itself reports `differ=0`
   (otherwise item 2 measures noise).

Then, in this order: tag the last commit that has the Rust sources `rust-final` (an annotated
tag, pushed), publish the stage0 release asset from that commit, commit the switch of every
script to stage0/stage2, and only then delete `compiler/`. A revert of that one commit brings
Rust back.

### 4.4 How long the corpus differential takes

Measured in CI with `ci/sondc-diff.sh` (Rust `sondc` against a copy of itself, `lib/
examples/ tests/`, both modes): **463 compiles in 52 and 56 seconds (two runs)**, so under a minute per target with
today's compiler and corpus; four targets, about 4 minutes. A Sond-built compiler will be slower
than the Rust one by a factor nobody can measure yet; at 10 times slower the gate would take
about 9 minutes per target. The gate runs it once per target.

## 5. The differential harness

`ci/sondc-diff.sh SONDC_A SONDC_B [PATH...]` compiles every `.snd` under the paths with both
binaries and compares three things per compile: the exit status, the diagnostics (stderr and
stdout) and the assembly. The assembly is caught without touching either compiler: a `cc` shim
first on `PATH` copies the `.s` that `sondc` hands to `cc` and fakes the link. Every compile runs
with an empty `HOME`, because the build cache lives under `$HOME/.cache/sond` and a hit would skip
the assembler. `SONDC_DIFF_MODES=plain|test` picks plain compiles and/or `--test --coverage`
compiles (the way `sond test` builds a file with test blocks). `SONDC_DIFF_KEEP=DIR` keeps both
sides of each difference.

Its own test, `ci/sondc-diff_test.sh`, runs it on fake compilers with known behaviour: identical
compilers agree, a changed assembly and a changed diagnostic are each named by file, the test
mode only touches files with test blocks, and a compiler that answers from its cache cannot hide
a difference.

The per-module differentials (sections 6.1 and 6.2) are Rust integration tests,
`compiler/tests/selfhost_*.rs`, that build the Sond dumper with the `sondc` under test and
compare its output with the Rust front end's on every corpus file.

## 6. Canonical dumps

### 6.1 Token dump

Input: a source file's bytes, unchanged. Output: one line per token,

    LINE:COL Kind[ payload]

then `end N` (the token count). `LINE` and `COL` are 1-based; the column counts characters
(Unicode scalar values), not bytes, as the Rust lexer does. `Kind` is the Rust `Token` variant
name (`Int`, `Ident`, `Let`, `FatArrow`, `Semicolon`, ...). Payloads: `Int` its value in signed
decimal; `Decimal` its lexeme; `Bool` `true` or `false`; `Ident` its name; `Str` the quoted byte
string (printable ASCII except `"` and `\` as itself, every other byte `\xHH` in lower-case hex).
An implicit `;` carries the position of the newline that produced it. A refused character prints
`error LINE:COL` and nothing else; any other lexer failure (an integer that does not fit, `0x`
with no digit) prints `error panic`.

### 6.2 AST dump

Input: the spliced program text (after include resolution), so the parser is compared alone.
Output: one S-expression per top-level item, in the order the driver receives them: functions,
then globals, structs, enums, externs, ports, `impl .. for` providers, uses. Atoms are bare
names, signed decimal integers, `nil` for an absent optional, and quoted byte strings as in 6.1.

    (fn VIS NAME (flags interrupt? wrapping? test? harness?) (test-name STR|nil)
        (params (NAME TYPE)...) (ret NAME|nil TYPE|nil) (requires E...) (ensures E...)
        (effects N...) (target-features N...) BLOCK)
    (global VIS mut|const NAME LEN|nil TYPE|nil E)
    (struct VIS NAME (NAME TYPE)...)
    (enum VIS NAME (variant NAME TYPE|nil)...)
    (extern SIG)   (port VIS NAME (sig SIG)...)   (impl-for PORT TARGET FN...)   (use PORT)
    SIG   = VIS NAME (params ...) (ret ...) (requires ...) (ensures ...) (effects ...)
    TYPE  = (named N) | (ptr TYPE) | (view TYPE LEN|nil)
    BLOCK = (block (lines L...) STMT... (tail E|nil))
    STMT  = (let mut|const NAME TYPE|nil LEN|nil E (where E...)) | (assign E E) | (return E|nil)
          | (for range|plain E|nil (invariant E...) BLOCK) | (break) | (continue) | (expr E)
          | (spawn E) | (par E...) | (par-let mut|const (names N...) (peers E...))
          | (par-reduce mut|const NAME OP (peers E...))
          | (graph-let mut|const NAME (node N E)... (yield E))
          | (lock NAME BLOCK) | (arena NAME BLOCK)
    E     = (int N) | (decimal LEXEME) | (str STR) | (bool B) | (var N) | (field E N)
          | (call E (arg NAME|nil E)...) | (list E...) | (index E E) | (slice E E|nil E|nil)
          | (struct-lit N (FIELD E)...) | (unary not|neg|bitnot E) | (binary OP E E)
          | (if E BLOCK BLOCK|nil) | (match E (arm VARIANT BINDING|nil BLOCK)...) | (cast E TYPE)
    OP    = + - * / % & | ^ << >> >>> == != < > <= >= and or implies in

`(lines ...)` is the block's `stmt_lines` vector exactly as the parser left it (it may be one
longer than the statements when the block has a tail). A positioned parse error prints
`error LINE:COL`; any other parser failure `error panic`.

The Rust side of both dumps is `compiler/tests/selfhost/dump.rs`, test support only (section 9).

## 7. Status and measurements

### 7.1 Baseline at the start of Phase 0 (debian:trixie)

- `cargo test --release`: 1035 passed, 4 failed (two Windows PE tests and the freestanding static
  binary need mingw / a static libc the image does not carry; one vector shift test).
- Stdlib gates (`ci/core-tests.sh`): 19 green, 87 red. The red ones fail in the libraries
  they include, which still pass integers as pointers (`heap.snd`, `io.snd`, `net.snd`, ...);
  after the typed-memory migration, `heap`, `vec`, `bytes` and `map` are typed.

### 7.2 Corpus differential timing, determinism, and the lexer

- Rust `sondc` against a copy of itself over `lib/ examples/ tests/`, plain and `--test --coverage`
  modes: `sondc-diff: compiles=463 same=463 differ=0 seconds=52` (56 in a second run). The Rust compiler is
  deterministic on the whole corpus (exit status, diagnostics, assembly), so stage1 against stage2
  can be held to byte equality.
- Token dump, Sond lexer against Rust lexer: `token dump: 349 files compared, 0 differ` (every
  `.snd` file of the corpus that is UTF-8), in under 3 seconds including building the dumper.
- `lib/compiler` tests under `sond test`: `lexer_test.snd` 17 tests, coverage 96 %;
  `tokdump_test.snd` 5 tests, 90 %; `token_test.snd` 4 tests, 100 %.

## 8. Known compiler bugs on the port's path

Each was reduced to a probe of a few lines and run in CI with the Rust `sondc` of the time.

| Bug | Minimal form | Status |
|---|---|---|
| A runtime slice (`u8[]`) returned by a call and passed straight as an argument arrives with length 0 | `fn mk() -> u8[] { let s: u8[] = heap_alloc(5)  s }`, then `ln(mk())` with `fn ln(s: u8[]) -> i64 { s.len }` prints 0; `let t: u8[] = mk()` then `t.len` prints 5. Same with a sub-slice: `fn mk(b: u8[]) -> u8[] { b[1:4] }`, `ln(mk(v))` prints 0, `let w: u8[] = mk(v)` then `ln(w)` prints 3 | fixed; tests in `compiler/tests/slices.rs`: `a_returned_slice_passed_on_is_whole_in_any_position`, `..._on_the_right_of_a_short_circuit`, `..._in_a_loop_condition`, none ignored |
| A function whose tail is a call returning a slice returns a broken slice | `fn mk() -> u8[] { heap_alloc(5) }`, `let t: u8[] = mk()`, `ln(t)` prints 0, and `ln(mk())` segfaults | fixed; tests in `compiler/tests/slices.rs`: `a_slice_returned_through_a_call_keeps_its_length`, `a_slice_returned_by_a_return_statement_from_a_call_keeps_its_length` |
| A struct or enum body written over several lines does not parse (`expected '}', got ';'`) | `struct P {\n x: i64\n y: *P\n}` | fixed test-first (section 9) |
| An untyped `let n = f()` where `f` returns `*Struct` can segfault | `let b = bytes_new()` then `bytes_push(b, 65)` | not reproduced with the compiler at the time: the probe ran correctly; the port writes the type on every such `let` anyway |
| A SHA-256 port to typed arrays computed wrong digests, cause unknown | not reduced in Phase 0 | superseded: `lib/any/crypto/hash/sha256.snd` runs on fixed-size typed views (`i64[8]`, `u8[64]`), and `sha256_test.snd` is green (8 of 8 in CI); the cause of the Phase 0 digests was never reduced |

The two slice bugs share one reading of the code, a hypothesis not yet proven by a fix: a runtime
slice is lowered to the 2-word struct `Slice_u8 { ptr, len }`, which a function returns by value in
RAX:RDX but which a callee receives by reference (its base address). A call result used directly
as an argument therefore passes RAX, the slice's `ptr`, where the address of a 2-word struct is
expected, and the callee reads its `len` from the first bytes of fresh memory (zero). A tail call
is the mirror case: the callee's RAX:RDX is taken for "the base address in RAX" that the return
point expands, so the slice is read through its own data pointer. The fix belongs in the lowering
(spill a struct-returning call to a frame temporary wherever an address is expected, keeping the
left-to-right order of arguments), and it touches every by-value struct, not only slices, which is
why it was not done as a side fix. Until then the port followed one rule that avoids both forms:
every slice-returning call is bound with a typed `let` before it is used, and no function ends in
a slice-returning call. The fix landed in the desugaring instead (a slice-returning call is bound to a typed temporary wherever it is an argument, in conditions,
returns, assignments, operands, short circuits and loop conditions), so the rule is no longer
needed.

A third probe printed garbage when the bytes of a `Bytes` were written with
`syscall(SYS_write, 1, int_from_ptr(d), n)` where `d: u8[] = bytes_data(out)`; the same strings
read back through `bytes_get` were right. Hypothesis: `int_from_ptr` of a runtime slice yields the
address of its 2-word struct, not its `ptr`. Not on the port's path (the dump writes through a
fixed `u8[4096]` view), not investigated further. Since then `syscall` takes the buffer itself
and `int_from_ptr` is refused outside `heap_alloc_ret_addr` (RFC-0028, E2508), so the
form of this probe no longer compiles.

## 9. What Phase 0 added to the Rust tree

Test support, which does not change `sondc`'s behaviour:

- `compiler/tests/selfhost/dump.rs`: the token and AST dumpers of section 6, as functions of a
  test crate (they use the public `tokenize_located`, `Parser::with_positions` and the AST types;
  nothing in `compiler/src` was added for them).
- `compiler/tests/selfhost_lexer.rs`: the token-dump differential (format test, edge cases, whole
  corpus).

One behaviour change, the bug fix of section 8, test first:

- `compiler/src/parser/tests.rs`: `a_struct_body_may_span_several_lines`,
  `an_enum_body_may_span_several_lines` (committed red first).
- `compiler/src/parser/mod.rs`: `eat_member_separator`, used by `parse_struct` and `parse_enum`
  between members: a comma, one or more newlines, or both. Every body that parsed before parses
  the same.

## 10. Estimate

The headline: **the Rust compiler is 33,309 production lines; ported, it should be 45,000 to
65,000 lines of Sond, and the work is the P1 language items of section 3 first, then the module
port, then the fixpoint and the deletion.** That is an estimate from one data point, not a measurement:

- The one measured port: `lexer.rs`, 532 production lines, became `lexer.snd`, 480 lines (plus
  101 of token table and 220 of dumper), and equals the Rust lexer on all 349 corpus files. Ratio
  0.9, but the lexer is the module that needs none of what Sond lacks (no sum types with data, no
  maps, no recursion over trees).
- The parser, the checks and the codegen are built on `enum` with data and `match`, `HashMap`,
  `Vec<Box<Expr>>` and `format!`. Each of those is written by hand in Sond today (tagged words, the
  `map.snd` table, `vec.snd` of `*T` through `int_from_ptr`, `bytes_append_*`), which is where the
  1.4 to 2 factor above comes from.
- The order of section 2.1 is also the order of risk: the AST dump (section 6.2) is the next gate,
  and it needs the slice bugs of section 8 fixed or strictly avoided, because the parser passes
  sub-slices of tokens and names everywhere.

First blocking issues, in order:

1. The runtime-slice return bugs (section 8): every helper that returns a `u8[]` has to be bound
   before use; the lowering fix is the first compiler change the port needs.
2. A typed vector of pointers (generics or a `Vec` of `*T` without `int_from_ptr`): the parser
   holds trees of `*Expr`, and every access today goes through an integer bridge.
3. The standard library outside `heap/vec/bytes/map`: 87 of 106 stdlib gates are red because
   `io`, `proc` and `env` still pass integers as pointers; the driver needs file IO, `argv` and
   running `cc`.
4. Decimal literals: `codegen` turns them into `f64` with Rust's `parse::<f64>()`; a correctly
   rounded decimal-to-double in Sond is needed before the x86-64 codegen can match byte for byte.
5. The SHA-256 bug (section 8) blocks `deps.rs` and the build cache.

## Current state

- The rows of the table in section 2 sum to 33,627 and its Total says 33,309: the Total leaves
  out the 318 lines of `testing.rs`.
- Section 2.1 (step 1) describes the Sond lexer without positions and without some tokens; section 7.2 is the
  measured state: the token dump carries LINE:COL and the corpus has 0 differences. The word `not`
  was retired in favour of `!` in both lexers.
- Section 4.3 requires `aarch64`, `pic16` and `windows` parity before the Rust code is deleted;
  the steps of section 2.1 port those targets after. The gate governs: the Rust code is deleted only
  after the verified fixpoint, the corpus and the tests, and after those three targets match.

## Note: the memory API these plans use

Where this RFC writes `peek8`/`poke8` or `int_from_ptr`, read the dereference forms of RFC-0026
(`*p`, `*(addr as *u8) = v`, in a file declared `unsafe`, RFC-0025) and `heap_alloc_ret_addr` of
RFC-0028. `peekN`/`pokeN` are removed (E2505); the plans keep their steps unchanged.

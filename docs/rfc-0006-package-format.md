# RFC-0006: Sond package format: Go taken to its logical conclusion

| Field       | Value                                  |
|-------------|----------------------------------------|
| RFC         | 0006                                   |
| Status      | Draft                                  |
| Date        | 2026-07-09                             |
| Authors     | Jhon Magdalena Vila                   |
| Based on    | Go package model |
| Related     | RFC-0004 (trust frontier), RFC-0000 (capabilities) |

## 0. Starting point: Go's model

Sond starts from Go's **package distribution model**, one of the best that exists. Its virtues are exactly what the AI era needs:

- **Decentralized**: no central registry. You import **from where the code lives** (its repository URL). No central chokepoint, no mutable namespace that is an object of *name-squatting* or fraudulent publication.
- **Transparent provenance**: reading the import you know where the package comes from.
- **Cryptographic integrity**: `go.sum` stores checksums; `sum.golang.org` is a tamper-proof *transparency log*.
- **Minimum Version Selection (MVS)**: **deterministic and reproducible** version resolution, no SAT solver, no npm "resolver roulette".
- **Minimal ceremony**: `go.mod` is small; no baroque manifest.

This RFC **keeps all of that** and asks: *is there one more step for when the one writing imports is an AI?* The answer is yes, and curiously **it is the direction Go is already heading** with its checksums: you just need to take it to its logical conclusion.

## 1. The specific problem of the AI era (with evidence)

Three problems of AI with dependencies, all **measured in real 2024-2025 studies**:

1. **Package hallucination** (USENIX Security 2025, arXiv:2406.10279): LLMs **invent package names** that do not exist in a systemic way (~1 in 5 depending on the model), and **43% of invented names repeat** -> *slopsquatting* (the attacker registers the hallucinated package).
2. **Use of deprecated/outdated APIs** (arXiv, 7 LLMs, 145 API mappings, 28,125 prompts): LLMs call **old** versions of libraries because their training is out of date -> *API drift*.
3. **Non-reproducibility** of AI-generated code (2025 empirical study): the same prompt produces different builds.

> **No study exists (as of Jul 2026) that ranks package distribution formats by "AI usability."** It is a gap. But the three problems above, cross-referenced, **determine** the ideal form: you must attack hallucination + drift + non-reproducibility all at once.

## 2. Honest survey of the state of the art (with AI lens)

| System | Package identity | Strength | Weakness for AI |
|--------|-----------------|----------|-----------------|
| **npm / PyPI / crates.io** | name + semver range, **central mutable** registry | huge ecosystem, discoverable | **worst case**: central namespace hallucinable -> slopsquatting; ranges -> drift |
| **Go modules** | `path@version` (URL) + checksum | **decentralized, checksummed, MVS reproducible, minimal ceremony** | identity coupled to **location** (moving/forking breaks the path); the AI can still hallucinate a plausible `github.com/x/y` |
| **Cargo** | name + semver, central registry | ergonomic, `Cargo.lock` | same class as npm: central + ranges |
| **Deno** | direct **URL** + lockfile | no central registry, integrity by lock | hallucinable URL / 404; identity = location |
| **Nix** | **hash of the derivation** | total reproducibility | heavy; at build level, not at code definition level |
| **Unison** | **hash of each definition's content** | **no dependency hell, codebase never broken, supply-chain resistant, no imports to break** | tiny ecosystem; big mental shift |

**Reading**: Go is one of the best because it already brings **decentralization + checksum + reproducibility**.
Its only weak point is that **identity = location+version**, not **content**. Unison solves
exactly that (identity = hash of content) but loses ergonomics. **The ideal is the union: the
Go philosophy, with Unison's content-based identity.**

## 3. The ideal format for Sond: Go + content-addressing + contracts

### 3.1 Identity = hash of content (the Unison piece)

Each **definition** (function, type, with its contracts included) is identified by the **hash of its
content** (its normalized AST + its contract). Not by a mutable name or by a URL.

This attacks the three problems in one stroke:
- **Hallucination -> impossible by construction**: a hash cannot be "invented" to resolve. And a
  **hallucinated friendly name simply does not resolve** (compilation error), never installs a malicious
  package in silence. The slopsquatting surface disappears.
- **API drift -> eliminated**: a hash fixes the exact definition and its contract. There is no "version
  range" that can drift. Updating is **explicitly re-pointing** to a new hash whose contract the
  compiler **re-verifies** against your usages -> if the new version breaks the contract, it does not compile.
- **Non-reproducibility -> eliminated**: content-addressed is bit-identical by definition. The "codebase
  is never broken" (Unison) comes for free.

### 3.2 Everything good from Go is preserved

- **Decentralized**: hashes are served from **any** mirror/repo/CDN: location becomes a
  **mere cache hint**, not the identity. Moving or forking no longer **breaks anything** (the hash is
  the same wherever it lives). This is *better* than Go: it fixes its only weak point without losing
  decentralization.
- **Checksum by default**: the hash **is** the checksum. `go.sum` stops being a separate file:
  integrity is in the reference itself.
- **Reproducible**: stronger than MVS: there is no version resolution at all; the hashes
  are the lockfile themselves.
- **Minimal ceremony**: the spirit of `go.mod` is maintained: a small manifest.

### 3.3 Contracts ARE the package interface (the Sond piece)

What a package **exports** is its **contract** (`requires`/`ensures`/types/effects), not just its signature. Why this is key for AI:
- The AI **reasons about the contract** (small, fits in context) instead of the implementation
  (large, out of context) -> mitigates the documented "context rot".
- When re-pointing to a new version, the compiler checks **contract against contract**: an
  update that changes observable behavior **does not compile** until you review it. This is the
  structural response to *API drift*.

### 3.4 Capability manifest (the security piece)

Each package declares the **capabilities it needs** (RFC-0000 Pillar 4). A package that claims to be a
"JSON parser" but asks for `CapNet` is **suspicious and auditable at a glance**. The AI cannot inject
a dependency that exfiltrates without its manifest declaring it and the compiler propagating it.

### 3.5 Friendly name layer -> resolves to hashes (Go ergonomics, Unison security)

To avoid typing hashes, there is a **name layer** (like Unison aliases or Go paths) that is
**pure metadata pointing to hashes**. You write `import http` (friendly); it resolves to the hash pinned in your
manifest. A name that the AI hallucinated and is not mapped to a hash **fails at compilation**; it never
installs anything. The best of both worlds: Go's convenience, Unison's security.

## 4. What it looks like (syntax draft)
```sond
// Package manifest: friendly names -> content hashes.
// Preserves Go's minimalist spirit.
package app

require {
    http  = sond:7f3a9c...    // content hash; location is just cache
    regex = sond:b21e08...
}

// In code: friendly names, hash resolution.
import http
import regex
```
Updating `http` = changing its hash in `require {}`; the compiler re-verifies all usages against the
new contract. If it breaks, it does not compile.

## 5. Comparison: why this is "Go, but better for AI"

| Property | Go | Sond (RFC-0006) |
|----------|-----|-----------------|
| Decentralized | Yes | Yes (better: location = cache only) |
| Cryptographic integrity | Separate `go.sum` | The hash **is** the identity |
| Reproducible | MVS | Total (hashes = lockfile) |
| Moving/forking a package | breaks the path | no impact (identity = content) |
| Package hallucination | possible (inventable path) | **impossible** (hash / unmapped name fails) |
| API drift | ranges can drift | **impossible** (hash fixes contract; upgrade re-verified) |
| Package interface | type signature | **contract** (AI-reasonable in context) |
| Dependency security | by convention | **verified capability manifest** |

## 6. Open questions

1. **Hash granularity**: per definition (Unison, maximum reuse but many hashes) or per module/package (closer to Go, more manageable)? Proposal: per definition internally, exposing friendly package names on top. **Pending** to decide the exact point.
2. **Discovery**: without a central registry, how does the AI (or the human) find a package that solves a need? Go solves this with known search engines/URLs; Unison with Unison Share. **Pending**: a discovery index that is NOT a mutable hallucinable namespace.
3. **Contract hashing**: the hash includes the contract, but does it include the implementation? If two different impls satisfy the same contract, are they the same package? Proposal: hash of the **contract** for the interface + hash of the **impl** for the artifact; allows swapping verified-equivalent impls.
4. **Interop with the non-content-addressed world** (npm, Go, C): via the trust frontier of RFC-0004
  (wrapper with contract + hash of the wrapper). **Pending** the exact import mechanism.
5. **Renaming and refactoring**: if identity is content, renaming a function does not change its hash
  (the name is metadata), which is great for AI, but how do name changes propagate in the friendly
  layer? (Unison solves this with `alias`/`update`.) **Pending** to define the flow.

## 7. Implementation plan (incremental, each slice shippable and tested)

The full format is large; it lands in slices, each one useful on its own and each keeping the
existing flat `include` working (additive, never a breaking migration). The FIRST slice delivers
the thing a reader notices immediately: **qualified referencing** (`module::name` instead of a
flat C-style global namespace), which is exactly the friendly-name layer of §3.5. Content
hashing (§3.1), contract re-verification (§3.3) and the capability manifest (§3.4) ride on top of
it in later slices; none of them changes the call-site surface, so the namespacing designed here
is stable.

### 7.1 Increment 1: namespaced `import` and qualified names (the §3.5 friendly-name layer)

*Built and merged. This section describes what the compiler does, not a proposal.*

**Surface.** A new top-level directive, additive alongside `include`:

```sond
import strings                  // namespace = the module's own name -> strings::itoa(x)
import strings as str           // explicit alias                    -> str::itoa(x)
```

The module name is resolved to a file the way `include` already resolves one: upward from the
importing file to the project's `lib/`. Where the file sits is a **hint**, not the module's
identity: §3.1 replaces the hint with a content hash without touching a single call site.

**Visibility finally means something.** Only `pub fn` and `pub let` are reachable through a
namespace. Everything else is private to its file, and RFC-0001 §4.2's module privacy stops being
a comment: `include` flattens a tree into one namespace and enforces nothing.

**Resolution model: `module::name` dies before the lexer.** The whole feature lives in
`resolve.rs`, ahead of tokenization, so the parser, the type checker, the prover and every backend
keep seeing exactly the flat program they saw before: no new AST node, no new call syntax, no
backend work. Two rewrites do it:

1. **Qualified names are substituted.** `str::itoa` becomes the name `itoa` denotes in that
   module. An alias binds in the importing file only: after `import strings as str`, the name
   `strings` no longer resolves there, and saying so is an error that names it.
2. **Private names are made unique.** A name that is not `pub` and collides across the include
   closure is rewritten, at its definition and at every whole-identifier use, to `name__f<id>`,
   where `<id>` identifies the file that defines it. The separator is `__` because the rewritten
   text goes back through the lexer, which admits only `[A-Za-z0-9_]`. Two files that each define
   a private `f` therefore coexist (the flat-namespace collision that plagues `include`
   disappears), while a `pub` name keeps the spelling its module published.

`::` and not `.`: a dot would be ambiguous against field access on a struct value, and the
disambiguation would have to happen after parsing, which is precisely the machinery this design
avoids. `include` (flat splice, deduped by canonical path) stays for compatibility.

**Testing note.** An assertion on the *resolved text* alone (`!combined.contains("::")`) cannot
catch an aliased import whose module body was never spliced: the text still looks right. A test
that never compiles and never runs the program is not a test of a compiler, so these tests execute
the produced binary.

### 7.2 Increment 2: the manifest and the content-addressed cache

Two files, and neither is a `go.mod`. Go's manifest is a build configuration that grew a lock
file; here the manifest is a **ledger of what was pinned**, and the identity it pins is not a
version string:

```sond
use strings = sond:sha256:923345ba8a4816339aeac609bef11aaa7dd88d46459bf8886ed8cc68833b3a8d
    from "github.com/example/strings@3d9f21c"
    grants {}
```

`deps.snd` sits in the project, one `use` per module, and every part of it is deliberate. The
**hash is the identity**, and it says which function produced it (`sond:sha256:`) so a later
algorithm can arrive without a flag day. The **`from` is a hint** (where `sond get` found these
bytes once, pinned to a commit that a moved tag can no longer lie about), and the build resolves
without ever reading it. The **`grants`** is where §3.4's capabilities land; it is written from the
first day, empty, so adding them later is filling a block in rather than changing the shape of
every line already on disk.

A tag can be repointed, a repository renamed or deleted, a mirror made to serve different bytes:
none of that can silently change what compiles, because none of that is the identity. This format
is what the compiler parses (`compiler/src/deps.rs`) and what `sond get` writes
(`lib/any/pkg/get.snd`): one shape, two implementations that a conformance vector keeps honest.

The **canonical form** the hash is taken over is fixed in `lib/any/pkg/canon.snd`: every `.snd`
file under the module root, paths relative with `/`, sorted bytewise as UTF-8, each contributed as
`u64_le(len(path)) || path || u64_le(len(content)) || content`, SHA-256 over the whole, contents
untouched. Not the AST: a hash over the bytes is one thing both a fetcher and a verifier can agree
on today, and the AST-level identity of §3.1 is a later refinement that changes what is hashed,
never the shape of the ledger.

The **cache** is `$SOND_CACHE/pkg` (else `~/.cache/sond/pkg`), one directory per module content,
named by its hash. A module appears there **only complete**: files are written to a sibling
`.get-<hash>` that is renamed into place when the last byte lands. A directory wearing the name of
a hash is therefore trustworthy, and `sond verify` recomputes every hash from the cache with no
network at all. `sond get` is the only place in the system that opens a socket; `sond build` and
`sond test` never do.

### 7.3 Later increments (ride on the above, do not change the call surface)

3. **Contract re-verification on update (§3.3):** re-pointing a hash re-checks contract against
   contract at every usage; an observable-behavior change does not compile.
4. **Capability manifest (§3.4):** each package declares its capabilities; the compiler propagates
   and audits them (RFC-0000 Pillar 4). Settled as the `grants` block of `deps.snd`
   (effect names), checked at build: see "Implemented" below.

Increment 1 answered "there is no way to reference by namespace"; Increment 2 moves identity from
the path to the bytes. Neither touched a call site, which was the point: the contract and
capability layers attach to a surface that is already stable.

---

*Conclusion: Sond's package format is the Go model (decentralized, checksummed,
reproducible, minimal), with identity moved from **where it lives** to **what it is** (Unison's content-addressing)
and with **the contract as interface**. It keeps what Go does well and closes its
cracks exactly where AI opens them.*

## One mechanism per job; `import` is withdrawn

The language keeps two forms: `include` brings in the files of a program (what is implemented), and
`use` binds a `port` to an implementation (RFC-0014). The `import` form of this RFC (sections 3 and
7.1, with `as` aliases and `::` qualified names) is withdrawn, and so is the `module` block as a
unit of RFC-0001. Package pinning by hash (section 3.5) stays; it resolves what `include` names, so
no new source form is needed. The sections above are kept as history and are not to be implemented.

## 8. Contract hash, grants and discovery

1. **Hash granularity and what the hash covers**: a package has TWO
   hashes. The **contract hash** is taken over its public interface only: for every `pub` function and
   struct, sorted by name, the signature, the `requires` and `ensures` clauses and the declared
   effects, in a canonical text. The **implementation hash** is the one that exists today: the bytes of
   every `.snd` under the module root (`lib/any/pkg/canon.snd`). The contract hash is the identity a
   user depends on; the implementation hash is the artifact. Re-pointing a dependency to a build with a
   different implementation hash and the same contract hash is accepted without review; a different
   contract hash does not compile until the pin in `deps.snd` is changed on purpose. Open questions 1
   and 3 of section 6 are closed by this.
2. **`grants`**: the block lists effect names, `grants { Net, FS }`,
   the same names as an `effects [..]` clause (RFC-0011). The compiler computes, for every function
   written in a pinned module, the effects it declares and those of everything it calls, and refuses
   the build when one is not granted. An empty block means the module is pure. Resources inside an
   effect (one host, one directory) are not part of this format.
3. **Discovery and interop**: both stay outside the compiler.
   Finding a package is done with tools (`sond get` already fetches by hash and by URL); a package
   from another ecosystem is wrapped in a module with a contract and pinned like any other. They are
   non-goals of this RFC, which closes open questions 2 and 4. Question 5 (renames) needs nothing: a
   name is metadata over the contract hash.

### Implementation order
(a) `iface_hash` of a module in the compiler (`compiler/src/iface.rs`), exposed as `sond iface-hash`;
(b) the `deps.snd` line carries both hashes and `sond verify` checks both; (c) the grants check.

### Implemented

All three are in. Tests: `compiler/tests/package_contract.rs` (contract hash, `deps.snd` contract
pin, `sond verify`, grants at build), `compiler/tests/deps_snd_conformity.rs` (the writer in
`get.snd` and the reader in `deps.rs` agree on the contract pin), `lib/any/pkg/get_test.snd`.

**(a) The canonical interface text, version 1** (`compiler/src/iface.rs`, which holds the normative
copy). The first line is `sond-iface/1`. Then one block per `pub fn` and `pub struct` of the
module, tests and harnesses left out, the blocks sorted bytewise by (name, kind, text) with `fn`
before `struct` on a tie:

```text
fn NAME(P1: T1, P2: T2) -> T        `-> (R: T)` for a named return, nothing for unit
requires E                          one line per proposition, in the written order
ensures E                           one line per proposition, in the written order
effects [A, B]                      only when a clause is written; names sorted, deduplicated
struct NAME { F1: T1, F2: T2 }      fields in declaration order (`struct NAME {}` when empty)
```

Every line ends in `\n`. Types are written as the parser holds them (`Cap[X]` is `Cap__X`).
Expressions are fully parenthesised (`(L op R)`, `(op E)`, `(E as T)`, `F(A, k=B)`, `E.f`, `E[I]`,
`E[L:H]`, `[A, B]`, `N { f: E }`, `(if C {T} else {F})`, `(match S {V(x) => {B}, W => {B}})`),
integers in decimal, decimals by their lexeme, strings quoted with `\\`, `\"`, `\n`, `\r`, `\t`
escaped and any other control character as `\u{HEX}`. A statement inside a contract has no
canonical form and is refused. The contract hash is SHA-256 of that text, in lowercase hex. A
module is every `.snd` file under its root except the `*_test.snd` ones, in the byte order of their
relative paths, with the lines that only wire files together (`include`, `import`, the `unsafe`
declaration, a `#[feature(..)]` gate on one of those) blanked; features are inactive. So bodies,
comments, whitespace, private items and the order of declarations do not move the hash; any change
to a public signature, a `requires`, an `ensures` or a written `effects` clause does.
`sond iface-hash <dir-or-file>` prints `sond:sha256:<hash>`; `--text` prints the text it hashes.

**(b) Both hashes in `deps.snd`.** The contract pin is optional and sits on the `use` line, after
the implementation hash:

```sond
use strings = sond:sha256:<implementation> contract sond:sha256:<contract>
    from "github.com/example/strings@3d9f21c"
    grants { Net }
```

A line without it reads as before. `sond get` keeps the contract the replaced block pinned when it
re-points a module to new bytes: moving the contract pin is a decision, and no tool takes it.
`sond verify [deps.snd]` recomputes, from the cache and with no network, the implementation hash
and then the contract hash of every pinned module; a module whose contract moved is refused with a
message that says the contract changed and that the pin is to be changed on purpose, and a module
with no contract pin is reported with the hash it would pin. (`pkg_verify` in `get.snd` checks the
implementation hash; the contract needs the parser, so it is checked by the compiler side.)

The cache layout is `$SOND_CACHE/pkg/<hash>` (else `~/.cache/sond/pkg/<hash>`), the bare hash, as
`get.snd` writes it; `deps.rs` used a `sha256-` prefix and was brought in line.

**(c) Grants at build.** A function belongs to a pinned module when the file it is written in lies
under that module's cache directory, whichever `include` brought it into the program. For each such
function (tests excluded), the effects it declares plus those of everything it calls, to a fixpoint
over the call graph of the whole program (`effects::performed_effects`), must each be named in the
module's `grants`; an effect on a resource, `Db(users)`, is granted by its name, `Db`. A missing
grant refuses the build and names the module, the function and the effect. `grants {}` means pure;
a grant that is not a bare effect name is refused when `deps.snd` is read. The same pass refuses a
build against a pinned module that contributes functions and whose interface no longer hashes to
its `contract` pin. The `deps.snd` that governs a program is the nearest one above its entry file,
and its text is part of the build cache key.

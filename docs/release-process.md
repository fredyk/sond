# Release process

Sond releases are cut from `main` by a bot that reads the commit messages, and are published to
**dist.sond.dev** as signed, content-addressed packages by the release workflow. Only compiled
binaries, licence texts, the standard library (without its tests) and its docs are published; no
test file and no compiler source ever is.

## Commit messages

The next version is computed from the commits since the last release, so every commit that lands
on `main` follows [Conventional Commits](https://www.conventionalcommits.org/):

    <type>[(<scope>)][!]: <description>

| Type | Use it for | Version bump |
|---|---|---|
| `feat` | a new feature | minor (patch before 1.0) |
| `fix` | a bug fix | patch |
| `revert` | reverting an earlier commit | patch |
| `docs`, `test`, `ci`, `build`, `chore`, `refactor`, `perf`, `style` | everything else | none |

A breaking change is marked with `!` after the type or scope (`feat(parser)!: ...`) or with a
`BREAKING CHANGE: <what breaks>` footer in the commit body. It bumps the major version, or the
minor version while Sond is before 1.0.

Before 1.0 the rules follow Cargo's: `0.y.z` to `0.y.(z+1)` is compatible, `0.y` to `0.(y+1)` may
break. A feature therefore bumps the patch and a breaking change the minor. Both are one setting in
`release-please-config.json` (`bump-patch-for-minor-pre-major` and `bump-minor-pre-major`).

The `commit-lint` workflow checks every pull request: its title (the subject of a squash merge) and
each of its commits must follow the form above (`ci/release/check-commit-title.sh`). Commits
without a valid prefix are not counted towards a release.

## Cutting a release

1. Every push to `main` runs the `release-please` workflow
   ([release-please](https://github.com/googleapis/release-please)). It keeps one pull request
   open, titled `chore(main): release X.Y.Z`, with the next version, the new `CHANGELOG.md` section
   and the version bump of `compiler/Cargo.toml` and `compiler/Cargo.lock`. It is updated as more
   commits land. Only `feat`, `fix`, `revert` and breaking changes open it.
2. Merging that pull request is the release. The bot tags the merge commit `vX.Y.Z`, creates the
   GitHub Release with the changelog, and calls the release workflow for the tag.
3. The release workflow (`.github/workflows/release.yml`) builds, smoke-tests and publishes the
   packages, then updates the Homebrew formula. Its jobs:

   | Job | What it does | Secrets |
   |---|---|---|
   | `prepare` | checks out the tag and checks that it is `v` plus the version in `compiler/Cargo.toml` (`ci/release/check-version.sh`) | none |
   | `build` | for `linux-amd64` and `linux-arm64`: builds `sondc` and `sond` as static musl binaries with cargo (`ci/release/build-compiler.sh`) and packs them with [`fredyk/sond-build-action`](https://github.com/fredyk/sond-build-action) | none |
   | `stdlib` | lays out the standard library package (`ci/release/stage-stdlib-package.sh`), prebuilds its modules with the linux-amd64 compiler (`sond pkg build`, see below), packs it the same way, and writes and checks `sond-lib-<version>.tgz` | none |
   | `smoke` | per target, installs the packages into a throwaway home and checks that `sondc --version` and `sond --version` report the release, that a hello program compiles and runs, and that `sond test` passes on a library test (`ci/release/smoke.sh`); arm64 runs under qemu-user | none |
   | `preflight` | verifies every bundle, refuses any test or source file, and asks dist.sond.dev whether each version is new or already published with the same object (`ci/release/publish.sh --dry-run`); prints the Homebrew formula the release would get | none |
   | `publish` | signs and publishes each package with [`fredyk/sond-publish-action`](https://github.com/fredyk/sond-publish-action), which also checks its inclusion in the transparency log; then commits the formula to the Homebrew tap (`ci/release/update-tap.sh`) | all three |

   Nothing is published unless every build and every smoke test passed and the preflight found no
   conflict. All jobs run on GitHub-hosted `ubuntu-24.04` runners.

A release can also be started by publishing a GitHub Release by hand for a tag `vX.Y.Z` whose
version matches `compiler/Cargo.toml`, or by running the release workflow by hand (see below).

### The first release

The bot starts with an empty `.release-please-manifest.json` and `initial-version: 0.1.0`, so the
first release pull request it opens is `0.1.0` (it needs at least one `feat` or `fix` commit on
`main`). After that release the manifest holds the released version and every next version is
computed from the commits. `initial-version` has no effect once a release exists.

## What gets published

| Package | Contents |
|---|---|
| `sondc-linux-amd64`, `sondc-linux-arm64` | `bin/sondc`, `bin/sond`, `share/licenses/<name>/` |
| `sond-stdlib` | `lib/sond/` (no `*_test.snd`, no `tests/`), `lib/sond-pkg/<target>/` (every module prebuilt as an object, grouped in `libsond.a`), `include/sond/` (each module's C and Sond header), `share/sond/Sond.md`, `share/man/man1/` |

The packages install into the same prefix (`~/.local`), the layout `sondc` looks in
(`~/.local/bin/sondc`, `~/.local/lib/sond`). The version of every package is the tag without its
`v`. The binaries are static: they link musl 1.2.5 and the Rust standard library, built with a
pinned Rust toolchain.

The arm64 `sondc` runs on arm64 Linux; its default output is still x86-64 code (`--target aarch64`
covers `--object` and `--shared`).

The format is dist.sond.dev's own (RFC-0024, `sondpkg` in
[fredyk/sond-distro-pkg](https://github.com/fredyk/sond-distro-pkg)): each package is a bundle
whose canonical object is addressed by its SHA-256 (`/o/sha256:<hex>`), and its entry in the
append-only transparency log is signed with the publisher's Ed25519 key. The first publish of a
name fixes its key; a version, once logged, can never point at another object.

## Verifying a published package

`sondpkg fetch` downloads a package and installs its payload only after the log entry's signature,
the object's hash and the inclusion proof all check out under the log's public key, which you pin
yourself instead of trusting the key the registry serves:

    git clone https://github.com/fredyk/sond-distro-pkg
    python3 sond-distro-pkg/sondpkg/bin/sondpkg fetch sondc-linux-amd64 0.1.0 \
      --url https://dist.sond.dev \
      --log-key 072f2d42e0c81e0d075a50585e63bfbe74f2f8d65a0d6db2c1185f432d5a44e8 \
      --into ./sond-0.1.0

It prints the object id, the log index and the tree size it checked. The same check on a bundle
you built yourself is `sondpkg verify-published <bundle> --url https://dist.sond.dev --log-key
<key>`, and `sondpkg object-id <bundle>` gives the object a rebuild must match.

## The library tarball and its prebuilt objects

The `stdlib` job runs the linux-amd64 compiler of the `build` job over the staged library:

    sond pkg build <stdlib>/lib/sond <stdlib>/lib/sond-pkg --target x86_64-linux \
      --include <stdlib>/include/sond

Every library module becomes `lib/sond-pkg/x86_64-linux/<module path>.o`, exactly what `sondc
<module> --pkg-module` writes: the code of that module's own functions and nothing else (no entry, no
runtime helpers, no data of its globals, which the program linking it defines once), every name a
library file defines spelled canonically (`name__p<hash of the file's path>`), so the object links
into any program whatever the program calls its own functions. Beside it, `<module path>.meta`
lists the runtime helpers the object calls, the symbols it leaves undefined and the ones it
defines. `libsond.a` groups every object once. `MANIFEST` lists every object as `<key> <sha256 of
the object> <sha256 of the meta> <path>`; `SKIPPED` lists each module that cannot be prebuilt (it
does not compile alone, or its code needs what only a whole program sets up: threads, a serial
port), with the compiler's first line (the job log prints it); a program compiles those from
source. Every module built also gets `include/sond/<module path>.h`, the C declarations of the
functions a C caller can call through a `sondc --object` build (`sondc --emit-c-header`), and
`include/sond/<module path>.snd`, its Sond interface (`sondc --emit-header`). Both published
compilers emit x86-64 by default, so one set of objects serves both.

The same three trees ship once more as `sond-lib-<version>.tgz` (`ci/release/lib-tarball.sh`):

    lib/                       the library sources
    pkg/x86_64-linux/          <module path>.o and .meta, libsond.a, MANIFEST, SKIPPED
    include/                   <module path>.h and <module path>.snd

Its bytes depend on the library only (sorted, no times, no owners). Before anything ships,
`ci/release/check-lib-tarball.sh` checks it: no test and no source, every MANIFEST lists exactly the
objects beside it with the hashes of each object and its meta, `libsond.a` holds exactly those
objects and defines no symbol twice, every object has both headers, every C header parses (`cc
-fsyntax-only`) and every Sond header parses (`sondc --entry-info`). A failure there fails the
`stdlib` job, and nothing is published. The tarball is kept as the run's artifact
`sond-lib-<version>`; on dist.sond.dev the same content is the `sond-stdlib` package.

What the objects are for: a hosted program (`sondc prog.snd`, `sond build`, `sond run`, and
`--test` builds) that includes library modules takes the object of each one that is fresh, and
generates and assembles code only for its own functions and for the modules without one. It still
reads and checks the whole program, so every error and warning is the one a source build gives.
Fresh means listed with the key the file has now: a Merkle hash of the file's bytes, its path under
the library root, the keys of the files it includes, the target, the active features and the
compiler's identity (its version and the SHA-256 of its sources, the same for every host), with the
object's and meta's bytes the ones listed. A change in a module makes its object and the objects of
every module above it stale; the modules below it stay prebuilt. Objects are looked for beside the
library root (`pkg/` beside `lib/`, as in the tarball; `<prefix>/lib/sond-pkg` beside the installed
`<prefix>/lib/sond`). When the objects do not link with the program, it is built from source.
Coverage, debug, obfuscated, replicated and cross builds compile the library from source, and
`SOND_NO_PKG=1` always does. With `SONDC_TIMINGS` set, the compiler prints `sondc-pkg: N prebuilt,
M from source`; `ci/lib-pkg-bench.sh` measures what the objects save on real programs.

## Dry run

Run the release workflow by hand (Actions, `release`, "Run workflow") with the tag and `dry_run`
ticked, which is the default. It does everything but publish: it builds, smoke-tests, runs the
preflight against dist.sond.dev and prints `would publish <name> <version> <object>` for each
package and the Homebrew formula. The `publish` job is skipped, so no secret is read.

## Re-running and rolling back

Re-running a release is safe: a package already logged with the same object is skipped. If a
rebuild produces different bytes for a version that is already logged, the preflight stops the run
before anything is published.

A published version cannot be removed or replaced: the log is append-only, which is what makes it
trustworthy. Rolling back means publishing a fixed version: land a `fix:` (or `revert:`) commit on
`main` and merge the release pull request that follows. If a release failed halfway, re-run the
release workflow for the same tag (by hand, with `dry_run` unticked): what is already logged is
skipped and the rest is published.

## Homebrew

The tap is [fredyk/homebrew-sond](https://github.com/fredyk/homebrew-sond)
(`brew install fredyk/sond/sond`), with one formula, `Formula/sond.rb`, generated by
`ci/release/brew-formula.sh` from the objects the release published: a `url` on dist.sond.dev and
its `sha256` per platform (`on_linux`, with `on_arm`/`on_intel`), and the standard library as a
resource installed into the formula's `lib/sond`, where `sondc` looks first. After a successful
publish the workflow pushes the formula as one commit `sond <version>` if the tap token secret is
set; without it the formula is only printed in the log.

## Secrets and settings

The secrets live in a GitHub environment named `release`; only the `publish` job uses that
environment.

| Secret | What it is |
|---|---|
| `SOND_PUBLISH_TOKEN` | the registry's publish token for dist.sond.dev, scoped to `sondc-*` and `sond-stdlib` |
| `SOND_SIGNING_KEY` | the publisher's Ed25519 signing key, as written by `sondpkg keygen` |
| `HOMEBREW_TAP_TOKEN` | optional: a token that can push to the Homebrew tap repository |

Repository settings the release flow relies on:

- Actions, General, Workflow permissions: allow GitHub Actions to create and approve pull
  requests, so that the bot can open the release pull request.
- Environment `release`: deployment branches and tags limited to `main` and `v*`.

The bot uses the workflow's own token. A release it creates therefore starts no other workflow by
itself, which is why `release-please.yml` calls the release workflow directly; and its release pull
request does not trigger the pull request checks. Giving the bot a token of its own would change
both: drop the call from `release-please.yml` then, or every release runs twice.

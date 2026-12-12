# RFC-0024: The Sond distro package system (dist.sond.dev)

| Field       | Value                                                        |
|-------------|--------------------------------------------------------------|
| RFC         | 0024                                                         |
| Status      | Draft                                                        |
| Date        | 2026-11-18                                                  |
| Authors     | Jhon Magdalena Vila                                         |
| Based on    | RFC-0006 (package format), RFC-0011 (effects & capabilities), RFC-0017 (TLS client) |
| Related     | RFC-0000 (capabilities), RFC-0004 (trust frontier)          |

## 0. What this is, and what it is NOT

Sond now boots a real Linux whose **PID 1, init, networking and shell are written in Sond**. A
usable operating system needs software beyond our own init: a kernel, a bootloader, a userland, a
container runtime. This RFC designs how that software is **packaged, served, verified and installed**
on the Sond distro, and the registry that hosts it: **dist.sond.dev**.

**This is NOT RFC-0006.** RFC-0006 is the format for **Sond-language libraries** that `sondc`
compiles against: decentralized, fetched from where the source lives, identity = content hash, no
central host **on purpose**. That stays as it is. This RFC is the **distro package system**: installable
components of the running OS (binary artifacts, their data, their metadata), served from a host of their
own because repackaged third-party software has no Sond source repo to live in. Two registries,
deliberately separate:

| | RFC-0006 (library registry) | RFC-0024 (distro registry) |
|---|---|---|
| Holds | Sond-language source libraries | installable OS components (ours + repackaged OSS) |
| Lives | the repos where code lives (decentralized) | **dist.sond.dev** (a home of its own) |
| Consumed by | `sondc` at build time | the distro's package manager at install time |
| Central host | no, by design | yes (`dist.sond.dev`) |

A future `pkg.sond.dev` is reserved for a third thing (repackaged OSS *libraries* for the language);
out of scope here.

## 1. The thesis: carry Sond's guarantees down to the OS

Every existing distro package manager was designed before supply-chain attacks and AI-written systems
were the norm. Sond already answers those at the language level (RFC-0006, RFC-0000): **content
identity, fail-closed names, declared capabilities, reproducibility, no arbitrary install-time code.**
The thesis of this RFC is simple and, as far as we know, unmatched by any shipping distro: **take those
same guarantees all the way down to the operating system's packages.** Not a clone of apt, apk or Nix:
a synthesis of their best ideas under Sond's invariants.

## 2. Honest survey (with the Sond lens)

| System | Identity | Strength | Weakness for us |
|--------|----------|----------|-----------------|
| **dpkg/apt, rpm/dnf** | name + version, mutable repo | huge, mature | **maintainer scripts run as root** (worst supply-chain surface); half-configured states; non-atomic |
| **apk (Alpine)** | name + version, signed index | tiny, fast, signed | still scripts; still a mutable name index |
| **pacman** | name + version | simple | scripts; partial-upgrade breakage |
| **Nix / Guix** | **hash of the build closure** | **atomic, reproducible, rollbackable, no half states** | a whole derivation language; heavy; steep |
| **OSTree / Silverblue** | commit hash of a **whole tree** | atomic image updates, rollback | coarse (image, not package); layering is bolted on |
| **Flatpak** | app id + runtime | sandboxed apps | app-level only, not a base OS |

**Reading.** apt/rpm give you packages but run code as root at install time and leave half states.
Nix/Guix give you atomicity + reproducibility but at the cost of a derivation language and weight.
OSTree gives you atomic images but at tree granularity. **The ideal: Nix's atomic, content-addressed,
rollbackable store, with Alpine's simplicity, with the "no install-time code" security stance made
absolute, expressed in Sond's own declarative data, and signed through a transparency log.**

## 3. The design

### 3.1 A package is immutable content + a declarative manifest. No scripts, ever.

A package is a **content-addressed bundle**: its files plus a declarative manifest, identified by the
SHA-256 over its canonical byte form (the exact scheme RFC-0006 fixes in `lib/any/pkg/canon.snd`). A
**hallucinated or mistyped name does not resolve** (compile/install error), never installs anything.

Crucially: **there are no maintainer scripts.** No preinst, no postinst, no triggers. Installing a
package **materializes its files into the store and links them into place**: nothing executes. This
closes, by construction, the single largest supply-chain hole in apt/rpm/npm. Everything a `postinst`
used to do (create a user, enable a service, place a config) is expressed **declaratively** in the
manifest and realized by the package manager itself, which is auditable and the same for every package.

### 3.2 A content-addressed store and atomic system *generations*

Packages are unpacked into a content-addressed store, one directory per package content, named by its
hash:

```
/sys/store/<sha256>/...        # immutable; a dir wearing a hash is complete and trustworthy
```

The **live system is a composed view**: a set of symlinks (or an overlay) from a *generation root*
into the store. An upgrade never mutates the running system in place: it **builds a new generation**
(a new root that links the new set of package hashes) and **switches atomically**. The previous
generation stays on disk, so **rollback is instant** and a power cut mid-upgrade leaves either the old
generation or the new one, never a half-configured Frankenstein. This is Nix's best idea, kept and
simplified: no derivation language, just hashes and generations.

### 3.3 The whole OS is one declarative *system manifest*

A machine is defined by a single file that lists the packages (by name → pinned hash) and the declared
configuration that composes it. The running OS is a **pure function of that manifest**: two machines
with the same system manifest are **bit-for-bit the same**. Installing, upgrading or removing is
**editing the system manifest and re-realizing** it; the manager computes the new generation.
Reproducible fleets fall out for free, and "what is on this box?" is answered by one file, not by
querying a mutable database that drifted from reality.

### 3.4 Every package declares its capabilities (RFC-0011/0000)

Each manifest declares the **capabilities the package needs**: network, specific devices, specific
paths, ports. A package that claims to be a text editor but asks for raw network and block-device
access is **suspicious at a glance and refused by policy**. The manager and, where the component is
itself Sond, the compiler, **propagate and enforce** these (RFC-0000 Pillar 4). This is the apt world's
"trust the maintainer" replaced with "the manifest declares and the system enforces."

### 3.5 Provenance, licence and reproducible builds

For a repackaged third-party component the manifest records, as **first-class, machine-checkable
fields**:

- **`license`**: the SPDX identifier (and the tier it maps to; see §7). Studying the licences
  becomes a field the registry gates on, not a wiki page.
- **`source`**: the upstream origin and the **hash of the exact source** that was built.
- **`recipe`**: the hash of the build recipe (inputs by hash → output). dist.sond.dev publishes the
  `(recipe-hash → output-hash)` mapping so **anyone can rebuild and verify bit-identity**; a compromised
  build server is detectable, Guix/Nix-grade.

### 3.6 Signatures and a transparency log

Every published version is **signed with Ed25519** (Sond already has `ed25519-sign.snd` /
`ed25519-verify.snd`). dist.sond.dev keeps an **append-only, Merkle-committed transparency log** of
`(name, version, content-hash, publisher-key, license, timestamp)`, in the spirit of Certificate
Transparency and Go's checksum database. A name→hash binding, once logged, **cannot be silently
repointed**; the client verifies a **log-inclusion proof** offline. There is no mutable namespace that
an attacker can take over or that an AI can hallucinate into.

## 4. What it looks like (syntax draft)

Manifests are **Sond data** (dogfooding: the toolchain parses them with Sond). A package manifest:

```sond
package busybox-static {
    version  = "1.37.0"
    content  = sond:sha256:9a1f...          // identity; dist.sond.dev is a cache for it
    license  = "GPL-2.0-only"               // SPDX; see §7
    tier     = public                        // public | internal | pending-permission
    source   = "https://github.com/sond-distro/busybox@<commit>"
    recipe   = sond:sha256:4c2e...          // reproducible-build recipe
    requires { libc = sond:sha256:... }     // deps by hash, never by range
    grants   { }                             // capabilities (RFC-0011); empty here
    provides { bin = ["sh", "ls", "mount"] }
}
```

The system manifest that composes a machine:

```sond
system "build-01" {
    use kernel       = sond:sha256:...
    use grub         = sond:sha256:...
    use sond-init    = sond:sha256:...       // our PID 1
    use busybox      = sond:sha256:...
    use containerd   = sond:sha256:...
    config {
        hostname = "build-01"
        services = [ "sond-init", "containerd" ]
    }
}
```

Upgrading `busybox` = changing its hash in the system manifest and re-realizing; the old generation
remains for rollback. No script ran; nothing half-applied.

## 5. Why this is "the good distros, but under Sond's invariants"

| Property | apt/rpm | Nix/Guix | Sond distro (RFC-0024) |
|----------|---------|----------|------------------------|
| Identity | name+version (mutable) | build-closure hash | **content hash** (RFC-0006 scheme) |
| Install-time code | **scripts as root** | build sandbox | **none, ever** |
| Atomic upgrade / rollback | no | yes | **yes (generations)** |
| Whole-system reproducibility | no | yes | **yes (one system manifest)** |
| Capabilities declared/enforced | no | no | **yes (RFC-0011)** |
| Name takeover / hallucination | possible | hard | **impossible (log + content id, fail-closed)** |
| Licence as checked field | no | partial | **yes (SPDX + tier gate)** |
| Manifest language | per-tool | a DSL (Nix) | **Sond data (dogfood)** |

## 6. The registry: dist.sond.dev

Three roles, all simple enough to run as **Sond services** on our own infra (`http-api.snd`,
`https`/TLS from RFC-0017, Postgres client or flat objects):

1. **Object store (CAS).** `GET https://dist.sond.dev/o/sha256:<hash>` returns the exact bytes. It
   **cannot lie**: the client re-hashes. It is a fast, always-available cache that fixes upstream
   availability (the "left-pad" problem) without being a trust root.
2. **Transparency log.** `GET /log/...` serves the append-only signed log and inclusion proofs (§3.6).
3. **Discovery index.** `GET /search?q=...` over names, `provides`, declared capabilities and licence,
   resolving to hashes. Fail-closed: an unknown name returns nothing, never a silent install. This is
   the answer to RFC-0006's open question on discovery, scoped to the distro.

**Publishing** (`sond dist publish`): canonicalize → hash → sign → upload the object → submit the log
entry. It requires a **publish capability** (a scoped token) **and** the publisher's Ed25519 key; the
first publish of a name establishes its key (TOFU, recorded in the log), later publishes must be signed
by that same key: no takeover.

**The manager on the distro** is a Sond program (extending the existing `lib/any/pkg/*`): resolve the
system manifest → fetch missing objects over the Sond TLS stack → verify **hash + signature + log
inclusion** → populate the store → build the new generation → switch atomically. `sond dist build` and
`sond dist switch` never touch the network; only `sond dist fetch` opens a socket (the RFC-0006
discipline, carried over).

## 7. Licensing: public first, internal only when forced, permission as last resort

The policy, in priority order (the **per-package** licence analysis is a separate document; this
RFC fixes the **mechanism**):

1. **Public distribution is the default.** Most of the minimum set is permissive or redistributable
   copyleft (kernel GPL-2.0, GRUB GPL-3.0, busybox GPL-2.0, musl MIT, containerd Apache-2.0): a public
   fork + a CI that builds and collects the artifact + public redistribution from dist.sond.dev is
   exactly what those licences allow, subject to their obligations (offer the corresponding source,
   keep notices, state changes).
2. **Prefer a permissive public alternative for anything problematic** before anything else, e.g.
   **toybox (0BSD)** instead of busybox, **musl (MIT)** instead of glibc, and **systemd-boot
   (LGPL-2.1)** as the primary bootloader instead of GRUB2 (GPL-3.0), which removes GRUB's
   anti-tivoization clause; with the kernel under GPL-2.0, tivoization exposure stays at zero even if
   locked-down hardware is ever shipped.
3. **Internal tier** (`tier = internal`, installable only with a licence issued to Sond developers):
   **only** for a component that is problematic to distribute publicly, **essential**, and **has no
   viable public alternative.** ⚠️ **Hard constraint: copyleft (GPL/LGPL/AGPL) forbids this tier**: it
   requires granting the same freedoms downstream, so "internal-only" is legal **solely** for permissive
   licences, software we own, or proprietary software with express permission. The registry **enforces**
   this: a copyleft `license` with `tier = internal` is **rejected**. In practice, for third-party open
   source this tier is **empty**: copyleft cannot be restricted and permissive licences need not be;
   so it houses only **Sond's own code** (PID 1, init, tools).
4. **Ask the copyright holder** for permission to distribute in Sond, **last resort**, for genuinely
   proprietary or restrictively-licensed essentials (e.g. certain `linux-firmware` blobs).

`containerd` (Apache-2.0) and its runtime `runc` (Apache-2.0) are **public, no problem**: on the
must-have list and fully distributable.

## 8. Open questions

1. **Store layout on a Sond-native root**: symlink forest vs overlay vs a bind-mount union: which the
   Sond init can compose fastest at boot.
2. **Generation GC**: when is an old generation collectable (keep N, keep pinned, keep referenced)?
3. **Partial fetch / deltas**: content-defined chunking for large objects (kernel, firmware) to avoid
   re-downloading a whole package for a small change.
4. **Bootstrapping the manager**: the first manager binary ships inside the distro image (as `sond-init`
   does today); after that it updates itself as a normal package.
5. **Interop with upstream build systems**: wrapping a Makefile/Meson build reproducibly inside a
   recipe whose only declared inputs are hashes.

## 9. Implementation plan (incremental, each slice shippable)

Reuses what already exists (`lib/any/pkg/canon.snd`, `get.snd`, `compiler/src/deps.rs`, the TLS stack,
`ed25519-*`, `sha256`, `http-api`). Each slice is useful alone and never breaks the one before.

1. **Package format + canonical hash**: reuse `canon.snd`; add the manifest schema (§4) and its parser
   in Sond. *Deliverable: `sond dist hash <dir>` reproduces an object hash.*
2. **CAS store + atomic realize**: the store, the generation root, atomic switch and rollback, all
   offline. *Deliverable: install/upgrade/rollback a package from a local object, no network.*
3. **dist.sond.dev object store + fetch**: the CAS endpoint and the Sond fetch client over TLS, with
   hash verification. *Deliverable: `sond dist fetch` pulls and verifies an object.*
4. **Signatures + transparency log**: Ed25519 sign/verify, the append-only log, inclusion proofs.
   *Deliverable: a fetch is rejected unless signed and logged.*
5. **System manifest + whole-system realize**: compose a machine from one manifest; reproducible boot
   image. *Deliverable: a test machine boots from a system manifest.*
6. **Capabilities + licence gate**: enforce `grants` (RFC-0011) and the §7 tier rules at publish and
   install. *Deliverable: a copyleft-internal package is refused; an over-privileged one is flagged.*
7. **Discovery index + publish**: search and `sond dist publish`.

---

*Conclusion: the Sond distro's packages are content-addressed, signed and logged like RFC-0006's
libraries; installed with the atomicity and rollback of Nix but without a derivation language; composed
from a single declarative system manifest; and, unlike every shipping distro, they **run no code at
install time** and **declare the capabilities they need.** It is the good distros' best ideas, unified
under Sond's own invariants, served from dist.sond.dev.*

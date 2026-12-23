#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Tests the release scripts under ci/release/ against fakes: no compiler, no network, no registry.
# Run from anywhere: ci/release/release_test.sh (bash, git, file, python3 with its yaml module).
[ -n "${BASH_VERSION:-}" ] || exec bash "$0" "$@"
set -u
here=$(cd "$(dirname "$0")" && pwd)
# The tap tests need git, the workflow tests python3-yaml and the build tests file.
command -v git >/dev/null && command -v file >/dev/null && python3 -c 'import yaml' 2>/dev/null ||
	{ apt-get update -qq && apt-get install -y -qq git python3 python3-yaml file; } >/dev/null 2>&1
t=$(mktemp -d "${TMPDIR:-/tmp}/release-test.XXXXXX")
trap 'rm -rf "$t"' EXIT
fails=0
check() { # check NAME COMMAND...
	local name=$1; shift
	if "$@"; then echo "ok   $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi
}
fails_with() { # fails_with COMMAND...: true when the command exits non-zero
	! "$@" >/dev/null 2>&1
}

# ---- check-version.sh TAG CARGO_TOML ----------------------------------------------------------
cv="$here/check-version.sh"
printf '[package]\nname = "sondc"\nversion = "0.1.0"\nedition = "2024"\n' >"$t/Cargo.toml"
printf '[package]\nname = "sondc"\nversion = "0.2.0-rc1"\n' >"$t/Cargo-rc.toml"
check "version: v0.1.0 matches 0.1.0 and prints it" test "$("$cv" v0.1.0 "$t/Cargo.toml" 2>/dev/null)" = 0.1.0
check "version: a pre-release tag matches its pre-release version" test "$("$cv" v0.2.0-rc1 "$t/Cargo-rc.toml" 2>/dev/null)" = 0.2.0-rc1
check "version: v0.2.0 against 0.1.0 is refused" fails_with "$cv" v0.2.0 "$t/Cargo.toml"
check "version: a tag without the v is refused" fails_with "$cv" 0.1.0 "$t/Cargo.toml"
check "version: a tag with a suffix the crate lacks is refused" fails_with "$cv" v0.1.0-rc1 "$t/Cargo.toml"
check "version: an empty tag is refused" fails_with "$cv" "" "$t/Cargo.toml"

# ---- stage-stdlib.sh SRC_LIB DEST -------------------------------------------------------------
st="$here/stage-stdlib.sh"
src="$t/lib"
mkdir -p "$src/any/sub/tests" "$src/x86_64/linux" "$src/any/tests"
for f in any/a.snd any/sub/b.snd x86_64/linux/testing.snd any/a_test.snd any/sub/tests/fixture.snd \
	any/tests/x.snd any/crypto_blocktest.snd any/gen.py any/README.md; do
	mkdir -p "$(dirname "$src/$f")"; echo "// $f" >"$src/$f"
done
"$st" "$src" "$t/staged" >/dev/null 2>&1
got=$(cd "$t/staged" 2>/dev/null && find . -type f | sort | tr '\n' ' ')
check "stdlib: ships the library .snd files, the test framework included" \
	test "$got" = "./any/a.snd ./any/sub/b.snd ./x86_64/linux/testing.snd "
check "stdlib: an existing destination is refused, never merged into" fails_with "$st" "$src" "$t/staged"

# ---- check-no-sources.sh TREE... ----------------------------------------------------------------
cns="$here/check-no-sources.sh"
mkdir -p "$t/clean/bin" "$t/clean/lib/sond/any" "$t/clean/share/licenses/x"
echo x >"$t/clean/bin/sondc"; echo x >"$t/clean/lib/sond/any/a.snd"; echo x >"$t/clean/share/licenses/x/COPYING"
check "no-sources: a clean payload passes" "$cns" "$t/clean"
cp -r "$t/clean" "$t/dirty1"; echo x >"$t/dirty1/lib/sond/any/a_test.snd"
check "no-sources: a _test.snd is refused" fails_with "$cns" "$t/dirty1"
cp -r "$t/clean" "$t/dirty2"; mkdir -p "$t/dirty2/lib/sond/tests"; echo x >"$t/dirty2/lib/sond/tests/v.snd"
check "no-sources: a tests/ directory is refused" fails_with "$cns" "$t/dirty2"
cp -r "$t/clean" "$t/dirty3"; echo x >"$t/dirty3/lib/sond/main.rs"
check "no-sources: compiler source is refused" fails_with "$cns" "$t/dirty3"
cp -r "$t/clean" "$t/dirty4"; mkdir -p "$t/dirty4/lib/sond/tests"
check "no-sources: even an empty tests/ directory is refused" fails_with "$cns" "$t/dirty4"
check "no-sources: every tree is checked, not only the first" fails_with "$cns" "$t/clean" "$t/dirty1"
check "no-sources: a missing tree is refused" fails_with "$cns" "$t/nope"

# ---- publish.sh [--dry-run] --url URL BUNDLE... -----------------------------------------------
pb="$here/publish.sh"
# A fake sondpkg: `show` reads NAME/VERSION from the bundle's MANIFEST; `object-id` prints the
# object named in the bundle's OBJECT file; publish and verify-published append to $CALLS.
cat >"$t/sondpkg" <<'EOF'
#!/bin/sh
cmd=$1; shift
case $cmd in
show) sed -n 's/^\(name\|version\) = /&/p' "$1/MANIFEST" ;;
verify-bundle) [ -f "$1/MANIFEST" ] && echo ok ;;
object-id) cat "$1/OBJECT" ;;
publish)
	b=$1; shift
	while [ $# -gt 0 ]; do case $1 in --token-file) tok=$(cat "$2"); shift 2 ;; --key-file) key=$(cat "$2"); shift 2 ;; *) shift ;; esac; done
	echo "publish $(basename "$b") token=$tok key=$key" >>"$CALLS"
	echo "object=$(cat "$b/OBJECT")"; echo log_index=7; echo tree_size=8 ;;
verify-published) echo "verify $(basename "$1")" >>"$CALLS" ;;
*) exit 9 ;;
esac
EOF
# A fake curl for GET <url>/log/lookup?name=N&version=V: answers from $REG/N/V (200 and the stored
# entry) or 404. Only -o FILE and -w '%{http_code}' are honoured, as publish.sh uses them.
cat >"$t/curl" <<'EOF'
#!/bin/sh
out=""; url=""
while [ $# -gt 0 ]; do case $1 in -o) out=$2; shift 2 ;; -w) shift 2 ;; -*) shift ;; *) url=$1; shift ;; esac; done
echo "GET $url" >>"$CALLS"
q=${url#*name=}; name=${q%%&*}; version=${url#*version=}
if [ -f "$REG/$name/$version" ]; then cat "$REG/$name/$version" >"$out"; printf 200; else : >"$out"; printf 404; fi
EOF
chmod +x "$t/sondpkg" "$t/curl"
mkbundle() { # mkbundle DIR NAME VERSION OBJECT
	mkdir -p "$1/payload/bin"; echo x >"$1/payload/bin/sondc"
	printf 'package "%s" {\nname = %s\nversion = %s\n}\n' "$2" "$2" "$3" >"$1/MANIFEST"
	echo "$4" >"$1/OBJECT"
}
mkbundle "$t/b/sondc-linux-amd64-0.1.0-aaa" sondc-linux-amd64 0.1.0 sha256:aaaa
mkbundle "$t/b/sond-stdlib-0.1.0-bbb" sond-stdlib 0.1.0 sha256:bbbb
export SONDPKG="$t/sondpkg" CURL="$t/curl" REG="$t/reg" CALLS="$t/calls"
mkdir -p "$REG"
run_pub() { : >"$CALLS"; "$pb" "$@" >"$t/pub.out" 2>&1; }

SOND_PUBLISH_TOKEN="" SOND_SIGNING_KEY="" run_pub --dry-run --url https://reg.test "$t/b/sondc-linux-amd64-0.1.0-aaa" "$t/b/sond-stdlib-0.1.0-bbb"
rc=$?
check "publish: a dry run of new versions succeeds without credentials" test $rc = 0
check "publish: a dry run says what it would publish" grep -q "would publish sondc-linux-amd64 0.1.0 sha256:aaaa" "$t/pub.out"
check "publish: a dry run never publishes" fails_with grep -q "^publish" "$CALLS"

SOND_PUBLISH_TOKEN="" SOND_SIGNING_KEY="" run_pub --url https://reg.test "$t/b/sondc-linux-amd64-0.1.0-aaa"
check "publish: a real run without credentials is refused" test $? != 0
check "publish: and asks the registry nothing" test ! -s "$CALLS"

SOND_PUBLISH_TOKEN=tok SOND_SIGNING_KEY=key run_pub --url https://reg.test "$t/b/sondc-linux-amd64-0.1.0-aaa" "$t/b/sond-stdlib-0.1.0-bbb"
check "publish: new versions are published" test $? = 0
check "publish: each bundle once, with the token and key" \
	test "$(grep -c '^publish .* token=tok key=key$' "$CALLS")" = 2
check "publish: each published bundle is verified in the log" test "$(grep -c '^verify' "$CALLS")" = 2
check "publish: the credentials never reach the output" fails_with grep -q "tok\|key=key" "$t/pub.out"

mkdir -p "$REG/sondc-linux-amd64"
printf 'index=3\nsond-dist-entry-v1\nname=sondc-linux-amd64\nversion=0.1.0\ncontent=sha256:aaaa\n' >"$REG/sondc-linux-amd64/0.1.0"
SOND_PUBLISH_TOKEN=tok SOND_SIGNING_KEY=key run_pub --url https://reg.test "$t/b/sondc-linux-amd64-0.1.0-aaa"
check "publish: the same version and object already published is a success (idempotent)" test $? = 0
check "publish: and is not sent again" fails_with grep -q "^publish" "$CALLS"

printf 'index=3\nsond-dist-entry-v1\nname=sondc-linux-amd64\nversion=0.1.0\ncontent=sha256:ffff\n' >"$REG/sondc-linux-amd64/0.1.0"
SOND_PUBLISH_TOKEN=tok SOND_SIGNING_KEY=key run_pub --url https://reg.test "$t/b/sond-stdlib-0.1.0-bbb" "$t/b/sondc-linux-amd64-0.1.0-aaa"
check "publish: a version already published with another object is refused (never overwritten)" test $? != 0
check "publish: and nothing is published, not even the bundles that were fine" fails_with grep -q "^publish" "$CALLS"
SOND_PUBLISH_TOKEN="" SOND_SIGNING_KEY="" run_pub --dry-run --url https://reg.test "$t/b/sondc-linux-amd64-0.1.0-aaa"
check "publish: a dry run also fails on a version taken by another object" test $? != 0
rm -rf "$REG/sondc-linux-amd64"

mkbundle "$t/b/sond-stdlib-0.1.0-ccc" sond-stdlib 0.1.0 sha256:cccc
mkdir -p "$t/b/sond-stdlib-0.1.0-ccc/payload/lib/sond/any"; echo x >"$t/b/sond-stdlib-0.1.0-ccc/payload/lib/sond/any/money_test.snd"
SOND_PUBLISH_TOKEN="" SOND_SIGNING_KEY="" run_pub --dry-run --url https://reg.test "$t/b/sond-stdlib-0.1.0-ccc"
check "publish: a bundle that carries a test file is refused, even in a dry run" test $? != 0

: >"$CALLS"
check "publish: no bundle is an error" fails_with "$pb" --dry-run --url https://reg.test

# ---- publish.sh records the objects of the release (OBJECTS_OUT) ------------------------------
mkdir -p "$REG/sond-stdlib"
printf 'index=4\nsond-dist-entry-v1\nname=sond-stdlib\nversion=0.1.0\ncontent=sha256:bbbb\n' >"$REG/sond-stdlib/0.1.0"
OBJECTS_OUT="$t/objects" SOND_PUBLISH_TOKEN=tok SOND_SIGNING_KEY=key \
	run_pub --url https://reg.test "$t/b/sondc-linux-amd64-0.1.0-aaa" "$t/b/sond-stdlib-0.1.0-bbb"
check "objects: one line per package, published now or before" \
	test "$(cat "$t/objects" 2>/dev/null)" = "$(printf 'sondc-linux-amd64 0.1.0 sha256:aaaa\nsond-stdlib 0.1.0 sha256:bbbb')"
rm -rf "$REG/sond-stdlib"

# ---- brew-formula.sh VERSION OBJECTS: the Homebrew formula, against a golden file -------------
bf="$here/brew-formula.sh"
h64() { printf "$1%.0s" $(seq 64); }
{
	echo "sondc-linux-amd64 0.3.1 sha256:$(h64 1)"
	echo "sondc-linux-arm64 0.3.1 sha256:$(h64 2)"
	echo "sondc-darwin-amd64 0.3.1 sha256:$(h64 3)"
	echo "sondc-darwin-arm64 0.3.1 sha256:$(h64 4)"
	echo "sondc-windows-amd64 0.3.1 sha256:$(h64 5)"
	echo "sond-stdlib 0.3.1 sha256:$(h64 6)"
} >"$t/all.objects"
"$bf" 0.3.1 "$t/all.objects" >"$t/sond.rb" 2>"$t/bf.err"
check "brew: the formula of a full release is the golden one" diff -u "$here/brew-formula.golden.rb" "$t/sond.rb"
grep -v darwin "$t/all.objects" >"$t/linux.objects"
"$bf" 0.3.1 "$t/linux.objects" >"$t/linux.rb" 2>/dev/null
check "brew: without darwin packages the formula has no macOS block" fails_with grep -q on_macos "$t/linux.rb"
check "brew: and still installs on Linux" grep -q "on_linux do" "$t/linux.rb"
grep -v stdlib "$t/all.objects" >"$t/nostd.objects"
check "brew: a release without the stdlib gives no formula" fails_with "$bf" 0.3.1 "$t/nostd.objects"
grep sond-stdlib "$t/all.objects" >"$t/onlystd.objects"
check "brew: a release without any Unix compiler gives no formula" fails_with "$bf" 0.3.1 "$t/onlystd.objects"
sed 's/ 0.3.1 / 0.3.0 /' "$t/all.objects" >"$t/old.objects"
check "brew: objects of another version are refused" fails_with "$bf" 0.3.1 "$t/old.objects"
check "brew: every URL is a dist.sond.dev object, none a source repository" \
	fails_with grep -E 'github' "$t/sond.rb"

# ---- update-tap.sh VERSION OBJECTS: commit the formula to the tap, push only with a token -----
ut="$here/update-tap.sh"
git init -q --bare "$t/tap.git"
git -C "$t/tap.git" symbolic-ref HEAD refs/heads/main
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
HOMEBREW_TAP_TOKEN="" TAP_URL="$t/tap.git" "$ut" 0.3.1 "$t/all.objects" >"$t/ut0.out" 2>&1
check "tap: without a token nothing is pushed" fails_with git -C "$t/tap.git" rev-parse -q --verify main
check "tap: without a token the formula is still printed" grep -q 'version "0.3.1"' "$t/ut0.out"
HOMEBREW_TAP_TOKEN=x TAP_URL="$t/tap.git" "$ut" 0.3.1 "$t/all.objects" >/dev/null 2>&1
check "tap: with a token the formula lands as Formula/sond.rb" \
	diff -u "$here/brew-formula.golden.rb" <(git -C "$t/tap.git" show main:Formula/sond.rb 2>/dev/null)
check "tap: in one commit named after the version" test "$(git -C "$t/tap.git" log -1 --format=%s main 2>/dev/null)" = "sond 0.3.1"
HOMEBREW_TAP_TOKEN=x TAP_URL="$t/tap.git" "$ut" 0.3.1 "$t/all.objects" >/dev/null 2>&1
check "tap: the same release twice is one commit" test "$(git -C "$t/tap.git" rev-list --count main 2>/dev/null)" = 1
check "tap: the token is never written into the clone's config" \
	fails_with grep -rq "x-access-token\|HOMEBREW_TAP_TOKEN=x" "$t/tap.git"

# ---- check-commit-title.sh SUBJECT...: Conventional Commits prefixes ---------------------------
cc="$here/check-commit-title.sh"
for ok in "feat: add slices" "fix(parser): keep the line of an error" "feat!: drop the old syntax" \
	"refactor(codegen)!: split the emitter" "docs: explain the release" "test: cover deref" \
	"ci: pin the actions" "chore(main): release 0.1.0" "perf: cache the symbol table" \
	"build: bump the toolchain" "style: format" "revert: undo the cache"; do
	check "commit title: accepted: $ok" "$cc" "$ok"
done
for bad in "lexer: keep the line of an error" "Feat: add slices" "feat:add slices" "feat: " \
	"feature: add slices" "Update README" "feat(): add slices" "fix (parser): x" ""; do
	check "commit title: refused: '$bad'" fails_with "$cc" "$bad"
done
check "commit title: one bad subject among good ones fails the lot" \
	fails_with "$cc" "feat: a" "wip" "fix: b"
"$cc" "feat: a" "wip on it" >/dev/null 2>"$t/cc.err"
check "commit title: the refusal names the offending subject" grep -qF "wip on it" "$t/cc.err"
check "commit title: no subject at all is a usage error" fails_with "$cc"

# ---- build-compiler.sh TARGET DEST: cargo for a static musl target -----------------------------
bc="$here/build-compiler.sh"
# A fake cargo: records its arguments and environment, then leaves sondc and sond where cargo
# would (CARGO_TARGET_DIR/<triple>/release/), unless FAKE_CARGO_SKIP names one to leave out.
cat >"$t/cargo" <<'EOF'
#!/bin/sh
echo "args: $*" >"$CALLS"
echo "RUSTFLAGS=$RUSTFLAGS" >>"$CALLS"
echo "LINKER=${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER:-}" >>"$CALLS"
echo "STRIP=${CARGO_PROFILE_RELEASE_STRIP:-}" >>"$CALLS"
triple=""; prev=""
for a in "$@"; do [ "$prev" = --target ] && triple=$a; prev=$a; done
mkdir -p "$CARGO_TARGET_DIR/$triple/release"
for b in sondc sond; do
	[ "$b" = "${FAKE_CARGO_SKIP:-}" ] && continue
	echo "$b for $triple" >"$CARGO_TARGET_DIR/$triple/release/$b"
done
EOF
chmod +x "$t/cargo"
run_bc() { : >"$CALLS"; CARGO="$t/cargo" CARGO_TARGET_DIR="$t/target" CHECK_STATIC=0 "$bc" "$@" >"$t/bc.out" 2>&1; }
run_bc linux-amd64 "$t/bin-amd64"
check "build: linux-amd64 builds and installs sondc and sond" \
	test "$(cat "$t/bin-amd64/sondc" "$t/bin-amd64/sond" 2>/dev/null)" = "$(printf 'sondc for x86_64-unknown-linux-musl\nsond for x86_64-unknown-linux-musl')"
check "build: both binaries are executable" test -x "$t/bin-amd64/sondc" -a -x "$t/bin-amd64/sond"
check "build: cargo is asked for a locked release build of both binaries" \
	grep -q -- "build --release --locked --manifest-path .*compiler/Cargo.toml --target x86_64-unknown-linux-musl --bin sondc --bin sond" "$CALLS"
check "build: paths of the build machine do not end up in the binaries" grep -q -- "RUSTFLAGS=.*--remap-path-prefix=" "$CALLS"
check "build: symbols are stripped" grep -q "^STRIP=symbols$" "$CALLS"
run_bc linux-arm64 "$t/bin-arm64"
check "build: linux-arm64 is the aarch64 musl target" grep -q -- "--target aarch64-unknown-linux-musl" "$CALLS"
check "build: linked by the aarch64 cross compiler driver" grep -q "^LINKER=aarch64-linux-gnu-gcc$" "$CALLS"
check "build: linux-arm64 installs its binaries" test -f "$t/bin-arm64/sond"
check "build: an unknown target is refused" fails_with env CARGO="$t/cargo" CARGO_TARGET_DIR="$t/target" "$bc" darwin-arm64 "$t/bin-x"
check "build: and builds nothing" test ! -e "$t/bin-x"
rm -rf "$t/target"
FAKE_CARGO_SKIP=sond run_bc linux-amd64 "$t/bin-nosond"
check "build: a missing binary fails the build" test $? != 0
rm -rf "$t/target"
: >"$CALLS"; CARGO="$t/cargo" CARGO_TARGET_DIR="$t/target" "$bc" linux-amd64 "$t/bin-dyn" >/dev/null 2>&1
check "build: a binary that is not statically linked is refused" test $? != 0

# ---- stage-stdlib-package.sh ROOT DEST: the sond-stdlib payload -------------------------------
sp="$here/stage-stdlib-package.sh"
root="$t/root"
mkdir -p "$root/lib/any/tests" "$root/tools" "$root/docs/man"
echo "// a" >"$root/lib/any/a.snd"; echo "// t" >"$root/lib/any/a_test.snd"; echo "// v" >"$root/lib/any/tests/v.snd"
printf '#!/bin/sh\necho "# Sond" >"$SOND_MD_OUT"\n' >"$root/tools/build-docs.sh"; chmod +x "$root/tools/build-docs.sh"
echo ".TH SONDC 1" >"$root/docs/man/sondc.1"; echo ".TH SOND 1" >"$root/docs/man/sond.1"
mkdir -p "$t/stdpay"
"$sp" "$root" "$t/stdpay" >/dev/null 2>&1
got=$(cd "$t/stdpay" 2>/dev/null && find . -type f | sort | tr '\n' ' ')
check "stdlib package: library, reference and man pages, no tests" \
	test "$got" = "./lib/sond/any/a.snd ./share/man/man1/sond.1 ./share/man/man1/sondc.1 ./share/sond/Sond.md "
printf '#!/bin/sh\nexit 1\n' >"$root/tools/build-docs.sh"
mkdir -p "$t/stdpay2"
check "stdlib package: a release never ships without its reference" fails_with "$sp" "$root" "$t/stdpay2"

# ---- smoke.sh TARGET BIN_DIR STDLIB_DIR TEST_FILE VERSION -------------------------------------
sm="$here/smoke.sh"
# Fake binaries: sondc writes a shell "program" that prints the greeting and exits 42; sond test
# exits FAKE_TEST_RC; both answer --version with FAKE_VERSION.
mkdir -p "$t/fakebin" "$t/fakelib/any" "$t/src/lib/any"
cat >"$t/fakebin/sondc" <<'EOF'
#!/bin/sh
[ "$1" = --version ] && { echo "sondc ${FAKE_VERSION:-0.3.1}"; exit 0; }
out=a.out; prev=""
for a in "$@"; do [ "$prev" = -o ] && out=$a; prev=$a; done
printf '#!/bin/sh\necho "hello from Sond"\nexit 42\n' >"$out"; chmod +x "$out"
EOF
cat >"$t/fakebin/sond" <<'EOF'
#!/bin/sh
[ "$1" = --version ] && { echo "sond ${FAKE_VERSION:-0.3.1}"; exit 0; }
[ "$1" = test ] && [ -f "$2" ] && exit "${FAKE_TEST_RC:-0}"
exit 3
EOF
chmod +x "$t/fakebin/sondc" "$t/fakebin/sond"
echo "// lib" >"$t/fakelib/any/words.snd"; echo "// test" >"$t/src/lib/any/words_test.snd"
smoke() { "$sm" "$1" "$t/fakebin" "$t/fakelib" "$t/src/lib/any/words_test.snd" "$2" >"$t/smoke.out" 2>&1; }
smoke linux-amd64 0.3.1
check "smoke: binaries that compile, run and test, at the right version, pass" test $? = 0
smoke linux-amd64 0.3.2
check "smoke: binaries that report another version fail" test $? = 1
check "smoke: and say which version they report" grep -q "sondc 0.3.1" "$t/smoke.out"
FAKE_TEST_RC=1 smoke linux-amd64 0.3.1
check "smoke: a failing library test fails" test $? = 1
smoke darwin-arm64 0.3.1
check "smoke: a target this machine cannot run is unverified (77)" test $? = 77
(cd "$t/src" && "$sm" linux-amd64 "$t/fakebin" "$t/fakelib" lib/any/words_test.snd 0.3.1 >"$t/smoke-rel.out" 2>&1)
check "smoke: a test file given relative to the checkout is found" test $? = 0
check "smoke: the version is required" fails_with "$sm" linux-amd64 "$t/fakebin" "$t/fakelib" "$t/src/lib/any/words_test.snd"

# ---- the workflows and the versioning bot's configuration -------------------------------------
repo=$(cd "$here/../.." && pwd)
# wf NAME EXPR: true when the Python expression EXPR holds; `w` maps each workflow to its parsed
# YAML, `cfg` and `manifest` are the versioning bot's configuration and manifest.
wf() {
	python3 -I -c '
import json, re, sys, yaml
repo, code = sys.argv[1], sys.argv[2]
def load(p):
    with open(repo + "/" + p) as f:
        d = yaml.safe_load(f)
    d["on"] = d.pop(True, d.get("on"))  # YAML 1.1 reads the key `on` as true
    return d
w = {n: load(".github/workflows/%s.yml" % n) for n in ("release", "release-please", "commit-lint")}
cfg = json.load(open(repo + "/release-please-config.json"))
manifest = json.load(open(repo + "/.release-please-manifest.json"))
def uses(d):
    for name, job in d["jobs"].items():
        if "uses" in job:
            yield name, job["uses"]
        for st in job.get("steps", []):
            if "uses" in st:
                yield name, st["uses"]
def text(x):
    return json.dumps(x)
sys.exit(0 if eval(code) else 1)
' "$repo" "$2" 2>"$t/wf.err"
}
wfcheck() { check "$1" wf "$1" "$2"; }
wfcheck "workflows: every job runs on a GitHub-hosted ubuntu-24.04 runner" \
	'all(j.get("runs-on") == "ubuntu-24.04" for d in w.values() for j in d["jobs"].values() if "uses" not in j)'
wfcheck "workflows: third-party actions are pinned by a full commit SHA" \
	'all(re.fullmatch(r"fredyk/sond-(build|publish)-action@v1|\./\.github/workflows/[a-z-]+\.yml|[\w.-]+/[\w.-]+@[0-9a-f]{40}", u) for d in w.values() for _, u in uses(d))'
wfcheck "workflows: the default token can only read, unless a job says otherwise" \
	'all(d.get("permissions") == {"contents": "read"} for d in w.values())'
wfcheck "release: a published Release, a manual run and a call from the versioning bot start it" \
	'w["release"]["on"]["release"] == {"types": ["published"]} and set(w["release"]["on"]["workflow_dispatch"]["inputs"]) == {"tag", "dry_run"} and set(w["release"]["on"]["workflow_call"]["inputs"]) == {"tag", "dry_run"}'
wfcheck "release: a manual run is a dry run unless told otherwise" \
	'w["release"]["on"]["workflow_dispatch"]["inputs"]["dry_run"]["default"] is True'
wfcheck "release: one run per tag at a time, never cancelled halfway" \
	'"tag" in text(w["release"]["concurrency"]["group"]) and w["release"]["concurrency"]["cancel-in-progress"] is False'
wfcheck "release: only the publish job sees a secret" \
	'[n for n, j in w["release"]["jobs"].items() if "secrets." in text(j)] == ["publish"]'
wfcheck "release: the publish job runs in the release environment and only when it is no dry run" \
	'w["release"]["jobs"]["publish"]["environment"] == "release" and "dry_run" in w["release"]["jobs"]["publish"]["if"]'
wfcheck "release: nothing is published before every target passed its smoke test" \
	'"smoke" in w["release"]["jobs"]["preflight"]["needs"] and "preflight" in w["release"]["jobs"]["publish"]["needs"]'
wfcheck "release: builds use the project build action, publishing the project publish action" \
	'any(u.startswith("fredyk/sond-build-action@") for n, u in uses(w["release"]) if n == "build") and any(u.startswith("fredyk/sond-publish-action@") for n, u in uses(w["release"]) if n == "publish")'
wfcheck "release: the tag is checked against the crate version" \
	'"check-version.sh" in text(w["release"]["jobs"]["prepare"])'
wfcheck "release: both Linux targets are built and smoke-tested" \
	'all(set(w["release"]["jobs"][j]["strategy"]["matrix"]["target"]) == {"linux-amd64", "linux-arm64"} for j in ("build", "smoke"))'
wfcheck "versioning bot: release-please, pinned, opening the release PR on pushes to main" \
	'w["release-please"]["on"]["push"]["branches"] == ["main"] and any("googleapis/release-please-action@" in u for _, u in uses(w["release-please"]))'
wfcheck "versioning bot: a release it creates starts the release workflow" \
	'any(j.get("uses") == "./.github/workflows/release.yml" and "release_created" in j.get("if", "") and j.get("secrets") == "inherit" for j in w["release-please"]["jobs"].values())'
wfcheck "versioning bot: one package, the whole tree, tagged v<version>" \
	'list(cfg["packages"]) == ["."] and cfg.get("include-component-in-tag") is False and cfg.get("include-v-in-tag", True) is True'
wfcheck "versioning bot: the first release is 0.1.0" \
	'cfg["packages"]["."]["initial-version"] == "0.1.0" and manifest == {}'
wfcheck "versioning bot: before 1.0 a breaking change bumps the minor, a feature the patch" \
	'cfg["bump-minor-pre-major"] is True and cfg["bump-patch-for-minor-pre-major"] is True'
wfcheck "versioning bot: it bumps the crate version and its lock file" \
	'{(e["path"], e["jsonpath"]) for e in cfg["packages"]["."]["extra-files"]} == {("compiler/Cargo.toml", "$.package.version"), ("compiler/Cargo.lock", "$.package[?(@.name.value==\"sondc\")].version")}'
wfcheck "versioning bot: only features, fixes and reverts make a release; other types are hidden" \
	'{c["type"] for c in cfg["changelog-sections"] if not c.get("hidden")} == {"feat", "fix", "revert"} and {c["type"] for c in cfg["changelog-sections"] if c.get("hidden")} >= {"docs", "test", "ci", "chore", "refactor", "perf", "build", "style"}'
wfcheck "commit lint: every pull request title and commit is checked" \
	'set(w["commit-lint"]["on"]["pull_request"]["types"]) >= {"opened", "edited", "synchronize", "reopened"} and "check-commit-title.sh" in text(w["commit-lint"])'

# ---- lib-tarball.sh STDLIB VERSION OUT: sond-lib-<version>.tgz from the stdlib payload ----------
# A payload as the release's stdlib job stages it: lib/sond (sources), lib/sond-pkg/<target> (objects,
# their metas, libsond.a and the MANIFEST) and include/sond (headers). The objects are real, from
# cc, so ar and nm see real members and symbols.
command -v cc >/dev/null && command -v nm >/dev/null && command -v ar >/dev/null ||
	{ apt-get update -qq && apt-get install -y -qq gcc libc6-dev binutils; } >/dev/null 2>&1
lt="$here/lib-tarball.sh"
cl="$here/check-lib-tarball.sh"
mkpayload() { # mkpayload DIR: a well-formed stdlib payload with one module, any/m
	local p=$1 pk=$1/lib/sond-pkg/x86_64-linux
	mkdir -p "$p/lib/sond/any" "$pk/any" "$p/include/sond/any" "$p/share/sond"
	printf 'pub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n' >"$p/lib/sond/any/m.snd"
	echo "reference" >"$p/share/sond/Sond.md"
	printf '#include <stdint.h>\nint64_t add__p0123456789(int64_t a, int64_t b) { return a + b; }\n' >"$t/m.c"
	cc -c "$t/m.c" -o "$pk/any/m.o"
	printf '# sond pkg 2 module\nruntime\nneeds\ndefines add__p0123456789\n' >"$pk/any/m.meta"
	cp "$pk/any/m.o" "$t/any__m.o" && rm -f "$pk/libsond.a" && ar rcsD "$pk/libsond.a" "$t/any__m.o"
	printf '# sond pkg 2 x86_64-linux\n%s %s %s any/m.o\n' "$(h64 a)" "$(sha256sum "$pk/any/m.o" | cut -d' ' -f1)" \
		"$(sha256sum "$pk/any/m.meta" | cut -d' ' -f1)" >"$pk/MANIFEST"
	: >"$pk/SKIPPED"
	printf '#pragma once\n#include <stdint.h>\nint64_t add(int64_t a, int64_t b);\n' >"$p/include/sond/any/m.h"
	printf '// Auto-generated Sond header.\n\npub extern fn add(a: i64, b: i64) -> i64\n' >"$p/include/sond/any/m.snd"
}
# A fake sondc for the Sond headers: `--entry-info FILE` parses when FILE has no `broken`.
printf '#!/bin/sh\n[ "$1" = --entry-info ] && ! grep -q broken "$2"\n' >"$t/fakesondc"; chmod +x "$t/fakesondc"
mkpayload "$t/std"
"$lt" "$t/std" 0.4.0 "$t/tb" >/dev/null 2>&1
tgz=$t/tb/sond-lib-0.4.0.tgz
check "lib-tarball: sond-lib-<version>.tgz is written" test -f "$tgz"
check "lib-tarball: lib/, pkg/<target>/ and include/ at the top, nothing else" \
	test "$(tar -tzf "$tgz" 2>/dev/null | grep -v '/$' | sort | tr '\n' ' ')" = \
	"include/any/m.h include/any/m.snd lib/any/m.snd pkg/x86_64-linux/MANIFEST pkg/x86_64-linux/SKIPPED pkg/x86_64-linux/any/m.meta pkg/x86_64-linux/any/m.o pkg/x86_64-linux/libsond.a "
"$lt" "$t/std" 0.4.0 "$t/tb2" >/dev/null 2>&1
check "lib-tarball: two builds of one payload are the same bytes" cmp -s "$tgz" "$t/tb2/sond-lib-0.4.0.tgz"
check "lib-tarball: an existing tarball is refused, never overwritten" fails_with "$lt" "$t/std" 0.4.0 "$t/tb"
mkdir -p "$t/nopkg"; cp -a "$t/std/." "$t/nopkg/"; rm -rf "$t/nopkg/lib/sond-pkg"
check "lib-tarball: a payload without objects is refused" fails_with "$lt" "$t/nopkg" 0.4.0 "$t/tb3"
mkdir -p "$t/noinc"; cp -a "$t/std/." "$t/noinc/"; rm -rf "$t/noinc/include"
check "lib-tarball: a payload without headers is refused" fails_with "$lt" "$t/noinc" 0.4.0 "$t/tb4"

# ---- check-lib-tarball.sh TGZ SONDC: the objects are the listed ones and the headers parse ------
check "check-lib: a well-formed tarball passes" "$cl" "$tgz" "$t/fakesondc"
badtgz() { # badtgz NAME EDIT...: a tarball of a payload changed by EDIT (run in the payload)
	rm -rf "$t/bad-$1"; mkpayload "$t/bad-$1"; local n=$1; shift
	(cd "$t/bad-$n" && "$@") && "$lt" "$t/bad-$n" 0.4.0 "$t/tb-$n" >/dev/null 2>&1
	echo "$t/tb-$n/sond-lib-0.4.0.tgz"
}
b=$(badtgz cparse sh -c 'printf "int64_t (;\n" >>include/sond/any/m.h')
check "check-lib: a C header that does not parse fails" fails_with "$cl" "$b" "$t/fakesondc"
b=$(badtgz sndparse sh -c 'printf "broken\n" >>include/sond/any/m.snd')
check "check-lib: a Sond header that does not parse fails" fails_with "$cl" "$b" "$t/fakesondc"
b=$(badtgz sum sh -c 'echo x >>lib/sond-pkg/x86_64-linux/any/m.o')
check "check-lib: an object that is not the one its MANIFEST lists fails" fails_with "$cl" "$b" "$t/fakesondc"
b=$(badtgz msum sh -c 'echo x >>lib/sond-pkg/x86_64-linux/any/m.meta')
check "check-lib: a meta that is not the one its MANIFEST lists fails" fails_with "$cl" "$b" "$t/fakesondc"
b=$(badtgz stray sh -c 'cp lib/sond-pkg/x86_64-linux/any/m.o lib/sond-pkg/x86_64-linux/any/n.o')
check "check-lib: an object its MANIFEST does not list fails" fails_with "$cl" "$b" "$t/fakesondc"
b=$(badtgz noar sh -c 'rm lib/sond-pkg/x86_64-linux/libsond.a')
check "check-lib: a target without libsond.a fails" fails_with "$cl" "$b" "$t/fakesondc"
b=$(badtgz twice sh -c 'cp lib/sond-pkg/x86_64-linux/any/m.o any__n.o && ar rcsD lib/sond-pkg/x86_64-linux/libsond.a any__n.o && rm any__n.o')
check "check-lib: a libsond.a with a member not listed, defining a symbol twice, fails" fails_with "$cl" "$b" "$t/fakesondc"
b=$(badtgz nohdr sh -c 'rm include/sond/any/m.h')
check "check-lib: an object without its C header fails" fails_with "$cl" "$b" "$t/fakesondc"
b=$(badtgz test sh -c 'echo x >lib/sond/any/m_test.snd')
check "check-lib: a test file in the tarball fails" fails_with "$cl" "$b" "$t/fakesondc"

echo "release_test: $fails failed"
[ "$fails" = 0 ]

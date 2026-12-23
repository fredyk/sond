// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Prebuilt library objects: `sond pkg build` compiles every library module into a relocatable
//! object of its own under `pkg/<target>/`, and a program that includes library modules links
//! their fresh objects instead of generating and assembling their code again. Only the program's
//! own code (and whatever the library cannot hold prebuilt) is compiled.
//!
//! The proof is end to end, with the real binaries: a program built with the prebuilt objects
//! prints and exits exactly as the same program built from source; the compiler says how many
//! modules it took prebuilt; a change to a module (even one it only includes) makes its object
//! stale, and stale or damaged objects are never used.

use sondc::scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SONDC: &str = env!("CARGO_BIN_EXE_sondc");
const SOND: &str = env!("CARGO_BIN_EXE_sond");
const TARGET: &str = "x86_64-linux";

// `scale` is private in both modules and in the program: three definitions the splice tells apart.
const M1: &str = "// Adds two numbers.\npub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\n\
                  fn scale(x: i64) -> i64 {\n    x * 10\n}\n\n\
                  pub fn add_scaled(a: i64, b: i64) -> i64 {\n    scale(a) + b\n}\n";
const M2: &str = "include \"any/m1.snd\"\n\n\
                  let mut calls: i64 = 0\n\
                  let mut hist: i64[4]\n\n\
                  // Twice the sum of two numbers.\n\
                  pub fn twice_sum(a: i64, b: i64) -> i64 {\n    add(a, b) * 2\n}\n\n\
                  fn scale(x: i64) -> i64 {\n    x * 100\n}\n\n\
                  pub fn big(x: i64) -> i64 {\n    scale(x)\n}\n\n\
                  pub fn count() -> i64 {\n    calls = calls + 1\n    hist[0] = calls * 3\n    calls\n}\n\n\
                  pub fn greet() -> i64 {\n    print(\"hi from m2\")\n    print(\" \")\n    print_int(calls + hist[0])\n    print(\" \")\n    0\n}\n";
const APP: &str = "include \"any/m2.snd\"\n\n\
                   fn scale(x: i64) -> i64 {\n    x + 1\n}\n\n\
                   fn main() -> i64 {\n\
                   \x20   print_int(add(2, 3))\n    print(\" \")\n\
                   \x20   print_int(add_scaled(2, 3))\n    print(\" \")\n\
                   \x20   print_int(twice_sum(3, 4))\n    print(\" \")\n\
                   \x20   print_int(big(7))\n    print(\" \")\n\
                   \x20   print_int(scale(7))\n    print(\" \")\n\
                   \x20   count()\n    count()\n\
                   \x20   greet()\n\
                   \x20   3\n}\n";
const EXPECTED: &str = "5 23 14 700 8 hi from m2 8 ";

/// A library tree with two modules (m2 includes m1), a test file and a module that does not
/// compile, laid out as the release tarball is (`lib/` beside `pkg/` and `include/`), and a
/// program beside it that includes the library.
fn tree(prefix: &str) -> Scratch {
    let dir = Scratch::new(prefix);
    let any = dir.join("lib/any");
    std::fs::create_dir_all(&any).unwrap();
    std::fs::write(any.join("m1.snd"), M1).unwrap();
    std::fs::write(any.join("m2.snd"), M2).unwrap();
    std::fs::write(
        any.join("m2_test.snd"),
        "include \"any/m2.snd\"\ninclude \"x86_64/linux/testing.snd\"\n\
         test \"twice\" {\n    assert(twice_sum(1, 2) == 6)\n}\n\
         test \"big\" {\n    assert(big(2) == 200)\n}\n",
    )
    .unwrap();
    std::fs::write(any.join("broken.snd"), "pub fn broken( -> i64 {\n").unwrap();
    // The test harness the test file includes, from the repository's own library.
    let linux = dir.join("lib/x86_64/linux");
    std::fs::create_dir_all(&linux).unwrap();
    for f in ["testing.snd", "syscall-nums.snd"] {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lib/x86_64/linux").join(f);
        std::fs::copy(&from, linux.join(f)).unwrap();
    }
    std::fs::create_dir_all(dir.join("app")).unwrap();
    std::fs::write(dir.join("app/main.snd"), APP).unwrap();
    dir
}

fn ok(o: &Output, what: &str) -> String {
    assert!(
        o.status.success(),
        "{what} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn pkg_build(dir: &Path) -> String {
    ok(
        &Command::new(SOND)
            .arg("pkg")
            .arg("build")
            .arg(dir.join("lib"))
            .arg(dir.join("pkg"))
            .arg("--include")
            .arg(dir.join("include"))
            .output()
            .unwrap(),
        "sond pkg build",
    )
}

/// What one compile said and did.
struct Build {
    status: std::process::ExitStatus,
    stderr: String,
}

impl Build {
    /// The `sondc-pkg:` line: how many library modules came prebuilt and how many from source.
    fn pkg_line(&self) -> Option<String> {
        self.stderr.lines().find(|l| l.starts_with("sondc-pkg:")).map(str::to_string)
    }
}

/// `sondc <entry> [extra] -o <out>` with timings on (they carry the `sondc-pkg:` line), the
/// library resolved from the tree and nothing from the machine's own HOME.
fn sondc(dir: &Path, entry: &Path, out: &Path, extra: &[&str], no_pkg: bool) -> Build {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut c = Command::new(SONDC);
    c.arg(entry).args(extra).arg("-o").arg(out).env("HOME", &home).env("SONDC_TIMINGS", "1");
    if no_pkg {
        c.env("SOND_NO_PKG", "1");
    } else {
        c.env_remove("SOND_NO_PKG");
    }
    let o = c.output().unwrap();
    Build { status: o.status, stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// Runs a built program: (stdout, exit code).
fn run(exe: &Path) -> (String, Option<i32>) {
    let o = Command::new(exe).output().unwrap();
    (String::from_utf8_lossy(&o.stdout).into_owned(), o.status.code())
}

fn obj(dir: &Path, rel: &str) -> PathBuf {
    dir.join("pkg").join(TARGET).join(format!("{rel}.o"))
}

/// Builds the program both ways and asserts the two binaries behave the same; returns the
/// prebuilt build's `sondc-pkg:` line and the program's stdout.
fn same_both_ways(dir: &Path, entry: &Path, extra: &[&str]) -> (String, String) {
    let pre = sondc(dir, entry, &dir.join("app_pkg"), extra, false);
    assert!(pre.status.success(), "the build with prebuilt objects: {}", pre.stderr);
    let src = sondc(dir, entry, &dir.join("app_src"), extra, true);
    assert!(src.status.success(), "the build from source: {}", src.stderr);
    assert!(
        src.pkg_line().is_none_or(|l| l.contains(" 0 prebuilt")),
        "SOND_NO_PKG=1 takes nothing prebuilt: {:?}",
        src.pkg_line()
    );
    let (a, b) = (run(&dir.join("app_pkg")), run(&dir.join("app_src")));
    assert_eq!(a, b, "the prebuilt build and the source build behave the same");
    (pre.pkg_line().unwrap_or_default(), a.0)
}

#[test]
fn every_library_module_becomes_an_object_laid_out_by_target_and_path() {
    let dir = tree("sond_pkg_layout");
    let said = pkg_build(&dir);
    let t = dir.join("pkg").join(TARGET);
    for rel in ["any/m1", "any/m2"] {
        assert!(obj(&dir, rel).is_file(), "pkg/{TARGET}/{rel}.o is built");
        assert!(t.join(format!("{rel}.meta")).is_file(), "pkg/{TARGET}/{rel}.meta is written");
    }
    assert!(!t.join("any/m2_test.o").exists(), "a test file is not a library module");
    let manifest = std::fs::read_to_string(t.join("MANIFEST")).expect("pkg/<target>/MANIFEST");
    let entries: Vec<&str> = manifest.lines().filter(|l| !l.starts_with('#')).collect();
    let paths: Vec<&str> = entries.iter().map(|e| e.rsplit(' ').next().unwrap()).collect();
    assert_eq!(
        paths,
        vec!["any/m1.o", "any/m2.o", "x86_64/linux/syscall-nums.o", "x86_64/linux/testing.o"],
        "one entry per object, sorted, nothing else:\n{manifest}"
    );
    for e in &entries {
        let f: Vec<&str> = e.split(' ').collect();
        assert_eq!(f.len(), 4, "`<key> <sha256 of the object> <sha256 of its meta> <path>`: {e}");
        assert!(f[..3].iter().all(|h| h.len() == 64), "three sha256 in hex: {e}");
    }
    let skipped = std::fs::read_to_string(t.join("SKIPPED")).expect("a module that does not compile is listed");
    assert!(skipped.starts_with("any/broken.snd:"), "{skipped}");
    assert!(said.contains("4 built") && said.contains("1 skipped"), "the run counts both: {said}");
    // libsond.a groups the objects: each defined once, no object twice.
    let members = ok(&Command::new("ar").arg("t").arg(t.join("libsond.a")).output().unwrap(), "ar t");
    let mut members: Vec<&str> = members.lines().collect();
    members.sort();
    assert_eq!(
        members,
        vec!["any__m1.o", "any__m2.o", "x86_64__linux__syscall-nums.o", "x86_64__linux__testing.o"],
        "libsond.a holds every object once"
    );
    let defined = ok(
        &Command::new("nm").arg("--defined-only").arg("-g").arg(t.join("libsond.a")).output().unwrap(),
        "nm",
    );
    let mut seen = std::collections::HashSet::new();
    for l in defined.lines().filter(|l| l.split_whitespace().count() == 3) {
        let name = l.split_whitespace().nth(2).unwrap();
        assert!(seen.insert(name.to_string()), "`{name}` is defined twice in libsond.a:\n{defined}");
        assert!(!name.starts_with("sond_"), "the runtime is not in a library object: `{name}`");
    }
    for h in ["any/m1.h", "any/m2.h", "any/m1.snd", "any/m2.snd"] {
        assert!(dir.join("include").join(h).is_file(), "include/{h} is generated");
    }
}

#[test]
fn a_program_takes_its_library_prebuilt_and_behaves_as_the_source_build() {
    let dir = tree("sond_pkg_program");
    pkg_build(&dir);
    let (line, out) = same_both_ways(&dir, &dir.join("app/main.snd"), &[]);
    assert_eq!(out, EXPECTED);
    assert_eq!(run(&dir.join("app_pkg")).1, Some(3), "the exit code is the program's");
    assert_eq!(line, "sondc-pkg: 2 prebuilt, 0 from source", "both modules came prebuilt");
}

#[test]
fn without_objects_the_program_builds_from_source_and_says_so() {
    let dir = tree("sond_pkg_none");
    let b = sondc(&dir, &dir.join("app/main.snd"), &dir.join("app_bin"), &[], false);
    assert!(b.status.success(), "{}", b.stderr);
    assert_eq!(b.pkg_line().as_deref(), Some("sondc-pkg: 0 prebuilt, 2 from source"));
    assert_eq!(run(&dir.join("app_bin")).0, EXPECTED);
}

#[test]
fn a_change_in_an_included_module_makes_every_object_above_it_stale() {
    let dir = tree("sond_pkg_stale");
    pkg_build(&dir);
    std::fs::write(dir.join("lib/any/m1.snd"), M1.replace("a + b\n", "a + b + 1\n")).unwrap();
    let (line, out) = same_both_ways(&dir, &dir.join("app/main.snd"), &[]);
    assert_eq!(line, "sondc-pkg: 0 prebuilt, 2 from source", "m1 changed, and m2 includes it");
    assert_eq!(out, "6 23 16 700 8 hi from m2 8 ", "the program runs the new source");
}

#[test]
fn a_change_in_a_module_leaves_the_modules_below_it_prebuilt() {
    let dir = tree("sond_pkg_partial");
    pkg_build(&dir);
    std::fs::write(dir.join("lib/any/m2.snd"), M2.replace("x * 100", "x * 1000")).unwrap();
    let (line, out) = same_both_ways(&dir, &dir.join("app/main.snd"), &[]);
    assert_eq!(line, "sondc-pkg: 1 prebuilt, 1 from source", "m1 did not change");
    assert_eq!(out, "5 23 14 7000 8 hi from m2 8 ");
}

#[test]
fn a_damaged_object_is_never_used() {
    let dir = tree("sond_pkg_damaged");
    pkg_build(&dir);
    let o = obj(&dir, "any/m2");
    let mut bytes = std::fs::read(&o).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&o, bytes).unwrap();
    let (line, out) = same_both_ways(&dir, &dir.join("app/main.snd"), &[]);
    assert_eq!(line, "sondc-pkg: 1 prebuilt, 1 from source", "m2's object is not the one listed");
    assert_eq!(out, EXPECTED);
}

#[test]
fn a_test_build_takes_the_library_prebuilt_and_passes_the_same() {
    let dir = tree("sond_pkg_test");
    pkg_build(&dir);
    let entry = dir.join("lib/any/m2_test.snd");
    let pre = sondc(&dir, &entry, &dir.join("t_pkg"), &["--test"], false);
    assert!(pre.status.success(), "{}", pre.stderr);
    assert_eq!(pre.pkg_line().as_deref(), Some("sondc-pkg: 4 prebuilt, 0 from source"), "m2, m1 and the harness's modules");
    let src = sondc(&dir, &entry, &dir.join("t_src"), &["--test"], true);
    assert!(src.status.success(), "{}", src.stderr);
    assert_eq!(run(&dir.join("t_pkg")), run(&dir.join("t_src")));
    assert_eq!(run(&dir.join("t_pkg")).1, Some(0), "the tests pass");
}

#[test]
fn coverage_and_debug_builds_compile_the_library_from_source() {
    let dir = tree("sond_pkg_cov");
    pkg_build(&dir);
    let entry = dir.join("lib/any/m2_test.snd");
    let cov = sondc(&dir, &entry, &dir.join("t_cov"), &["--test", "--coverage"], false);
    assert!(cov.status.success(), "{}", cov.stderr);
    assert!(
        cov.pkg_line().is_none_or(|l| l.contains(" 0 prebuilt")),
        "a coverage build measures the library's own statements: {:?}",
        cov.pkg_line()
    );
    let dbg = sondc(&dir, &dir.join("app/main.snd"), &dir.join("app_dbg"), &["--debug"], false);
    assert!(dbg.status.success(), "{}", dbg.stderr);
    assert!(dbg.pkg_line().is_none_or(|l| l.contains(" 0 prebuilt")), "{:?}", dbg.pkg_line());
}

#[test]
fn an_error_in_the_program_reads_the_same_with_or_without_prebuilt_objects() {
    let dir = tree("sond_pkg_error");
    pkg_build(&dir);
    std::fs::write(dir.join("app/bad.snd"), "include \"any/m2.snd\"\n\nfn main() -> i64 {\n    twice_sum(1)\n}\n").unwrap();
    let pre = sondc(&dir, &dir.join("app/bad.snd"), &dir.join("bad1"), &[], false);
    let src = sondc(&dir, &dir.join("app/bad.snd"), &dir.join("bad2"), &[], true);
    assert!(!pre.status.success() && !src.status.success());
    let strip = |s: &str| s.lines().filter(|l| !l.starts_with("sondc-timing:")).collect::<Vec<_>>().join("\n");
    assert_eq!(strip(&pre.stderr), strip(&src.stderr));
    assert_eq!(pre.status.code(), src.status.code());
}

#[test]
fn the_pkg_key_of_a_module_is_the_one_its_manifest_lists() {
    let dir = tree("sond_pkg_key");
    pkg_build(&dir);
    let key = ok(
        &Command::new(SONDC).arg(dir.join("lib/any/m2.snd")).arg("--pkg-key").output().unwrap(),
        "sondc --pkg-key",
    );
    let manifest = std::fs::read_to_string(dir.join("pkg").join(TARGET).join("MANIFEST")).unwrap();
    assert!(
        manifest.lines().any(|l| l.starts_with(key.trim()) && l.ends_with(" any/m2.o")),
        "key {key} must be the manifest's for any/m2.o:\n{manifest}"
    );
    assert!(!dir.join("m2").exists(), "a query writes no artefact");
}

#[test]
fn the_headers_parse() {
    let dir = tree("sond_pkg_headers");
    pkg_build(&dir);
    for rel in ["any/m1", "any/m2"] {
        let h = dir.join("include").join(format!("{rel}.h"));
        ok(
            &Command::new("cc").arg("-fsyntax-only").arg("-x").arg("c").arg(&h).output().unwrap(),
            "cc -fsyntax-only on the C header",
        );
        let snd = dir.join("include").join(format!("{rel}.snd"));
        ok(&Command::new(SONDC).arg("--entry-info").arg(&snd).output().unwrap(), "the Sond header parses");
    }
    let m2 = std::fs::read_to_string(dir.join("include/any/m2.h")).unwrap();
    assert!(m2.contains("int64_t twice_sum(int64_t a, int64_t b);"), "{m2}");
    assert!(!m2.contains(" scale("), "a private function is not part of the interface: {m2}");
}

#[test]
fn the_objects_stay_fresh_when_the_tree_moves() {
    let dir = tree("sond_pkg_moved");
    pkg_build(&dir);
    let moved = dir.join("elsewhere/deeper");
    std::fs::create_dir_all(&moved).unwrap();
    for d in ["lib", "pkg", "include", "app"] {
        std::fs::rename(dir.join(d), moved.join(d)).unwrap();
    }
    let (line, out) = same_both_ways(&moved, &moved.join("app/main.snd"), &[]);
    assert_eq!(line, "sondc-pkg: 2 prebuilt, 0 from source", "the key does not depend on where the tree is");
    assert_eq!(out, EXPECTED);
}

#[test]
fn an_installed_library_finds_its_objects_in_sond_pkg_beside_it() {
    // The install prefix layout: <prefix>/lib/sond and <prefix>/lib/sond-pkg, with the library
    // resolved as the system one (~/.local/lib/sond) from a program anywhere.
    let dir = tree("sond_pkg_installed");
    let home = dir.join("home");
    let prefix_lib = home.join(".local/lib");
    std::fs::create_dir_all(&prefix_lib).unwrap();
    std::fs::rename(dir.join("lib"), prefix_lib.join("sond")).unwrap();
    std::fs::remove_file(prefix_lib.join("sond/any/broken.snd")).unwrap();
    let built = Command::new(SOND)
        .arg("pkg")
        .arg("build")
        .arg(prefix_lib.join("sond"))
        .arg(prefix_lib.join("sond-pkg"))
        .env("HOME", &home)
        .output()
        .unwrap();
    ok(&built, "sond pkg build of an installed library");
    assert!(prefix_lib.join("sond-pkg").join(TARGET).join("any/m2.o").is_file());
    let (line, out) = same_both_ways(&dir, &dir.join("app/main.snd"), &[]);
    assert_eq!(line, "sondc-pkg: 2 prebuilt, 0 from source");
    assert_eq!(out, EXPECTED);
}

#[test]
fn a_staged_library_resolves_its_includes_inside_itself_whatever_its_root_is_called() {
    // A release stages the library as <stage>/lib/sond, a root no include walks up to, on a
    // machine whose HOME has no library: every module must still find what it includes.
    let dir = tree("sond_pkg_staged");
    let staged = dir.join("stage/lib/sond");
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::rename(dir.join("lib"), &staged).unwrap();
    let home = dir.join("emptyhome");
    std::fs::create_dir_all(&home).unwrap();
    let said = ok(
        &Command::new(SOND)
            .arg("pkg")
            .arg("build")
            .arg(&staged)
            .arg(dir.join("stage/lib/sond-pkg"))
            .env("HOME", &home)
            .output()
            .unwrap(),
        "sond pkg build of a staged library",
    );
    let skipped = std::fs::read_to_string(dir.join("stage/lib/sond-pkg").join(TARGET).join("SKIPPED")).unwrap();
    assert_eq!(skipped.lines().count(), 1, "only the broken module is skipped:\n{skipped}");
    assert!(
        !skipped.contains(".sond-pkg-work") && !skipped.contains(&*dir.to_string_lossy()),
        "SKIPPED names modules by their library path, never by where they were built:\n{skipped}"
    );
    assert!(said.contains("4 built"), "{said}");
}

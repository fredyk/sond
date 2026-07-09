// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Binary obfuscation flags (`--strip`, `--encrypt-strings`, `--flatten`,
//! `--rename-internal`, and the umbrella `--obfuscate`).
//!
//! The HARD invariant across every obfuscation combination: a shared library's EXPORTED
//! `pub fn` symbols survive by name in the dynamic symbol table, so the C ABI still links.
//! Only internals may be stripped, renamed or hidden.

use std::path::{Path, PathBuf};
use std::process::Command;

fn tmp(sub: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("obf-{sub}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Compile `src` with the given sondc flags; panics with sondc's stderr on failure.
fn sondc(src: &str, out: &Path, flags: &[&str]) {
    let snd = out.with_extension("snd");
    std::fs::write(&snd, src).expect("source writable");
    let r = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .args(flags)
        .arg(&snd)
        .arg("-o")
        .arg(out)
        .output()
        .expect("sondc runnable");
    assert!(
        r.status.success(),
        "sondc {:?} must build {}: {}",
        flags,
        out.display(),
        String::from_utf8_lossy(&r.stderr)
    );
}

/// The static symbol table (`nm`), as a set of names. Empty when stripped.
fn nm_symbols(bin: &Path) -> String {
    let r = Command::new("nm").arg(bin).output().expect("nm runnable");
    // `nm` exits non-zero with "no symbols" once stripped; that is an empty table, not an error.
    String::from_utf8_lossy(&r.stdout).into_owned()
}

/// The dynamic symbol table (`nm -D`), what a C linker binds against.
fn nm_dynamic(bin: &Path) -> String {
    let r = Command::new("nm").arg("-D").arg(bin).output().expect("nm -D runnable");
    String::from_utf8_lossy(&r.stdout).into_owned()
}

const LIB: &str = "\
pub fn api_add(a: i64, b: i64) -> i64 { helper(a) + b }
fn helper(x: i64) -> i64 { x + 1 }
";

#[test]
fn strip_drops_internal_symbols_but_keeps_exported_ones() {
    let dir = tmp("strip");

    // Baseline (no --strip): the internal `helper` is present in the static symbol table.
    let plain = dir.join("libplain.so");
    sondc(LIB, &plain, &["--shared"]);
    assert!(
        nm_symbols(&plain).contains("helper"),
        "without --strip the internal symbol `helper` must be in the symbol table (sanity)"
    );

    // With --strip: the exported `api_add` stays in the DYNAMIC table (C ABI intact),
    // while the internal `helper` is gone from the static symbol table.
    let stripped = dir.join("libstripped.so");
    sondc(LIB, &stripped, &["--shared", "--strip"]);
    assert!(
        nm_dynamic(&stripped).contains("api_add"),
        "exported pub fn `api_add` must survive --strip in the dynamic symbol table"
    );
    assert!(
        !nm_symbols(&stripped).contains("helper"),
        "internal `helper` must be stripped from the static symbol table"
    );

    // Keep it runnable: a C host links against the stripped .so by name and calls it.
    assert_eq!(
        link_and_call(&dir, &stripped, "api_add", "api_add(2, 3)"),
        6,
        "the stripped shared library must still link and run: api_add(2,3) = helper(2)+3 = (2+1)+3 = 6"
    );
}

/// Links a tiny C host against `lib` (by its `-l<name>` short name), calling `expr`, and returns
/// the host's exit code. Proves the stripped/obfuscated library still satisfies the C ABI.
fn link_and_call(dir: &Path, lib: &Path, decl: &str, expr: &str) -> i32 {
    let stem = lib.file_stem().unwrap().to_string_lossy();
    let short = stem.strip_prefix("lib").unwrap_or(&stem);
    let c = dir.join(format!("host_{short}.c"));
    std::fs::write(
        &c,
        format!("long {decl}(long, long);\nint main(void) {{ return (int)({expr}); }}\n"),
    )
    .unwrap();
    let host = dir.join(format!("host_{short}"));
    let r = Command::new("cc")
        .arg(&c)
        .arg("-o")
        .arg(&host)
        .arg(format!("-L{}", dir.display()))
        .arg(format!("-l{short}"))
        .arg(format!("-Wl,-rpath,{}", dir.display()))
        .output()
        .expect("cc runnable");
    assert!(
        r.status.success(),
        "the C host must link against {}: {}",
        lib.display(),
        String::from_utf8_lossy(&r.stderr)
    );
    Command::new(&host).status().expect("host runs").code().unwrap()
}

/// Does the raw binary contain `needle` as literal bytes anywhere?
fn binary_contains(bin: &Path, needle: &str) -> bool {
    let bytes = std::fs::read(bin).expect("binary readable");
    bytes
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

/// Runs an executable and returns its captured stdout.
fn run_stdout(bin: &Path) -> String {
    let r = Command::new(bin).output().expect("program runs");
    assert!(r.status.success(), "program must exit 0: {}", String::from_utf8_lossy(&r.stderr));
    String::from_utf8_lossy(&r.stdout).into_owned()
}

const SECRET: &str = "PLUGIN_LICENSE_SECRET_7Q";

#[test]
fn encrypt_strings_hides_the_literal_but_prints_it_identically() {
    let dir = tmp("encstr");
    let src = format!("fn main() -> i64 {{ print(\"{SECRET}\")\n0 }}\n");

    // Baseline: the plaintext literal is visible in the binary and printed verbatim.
    let plain = dir.join("plain");
    sondc(&src, &plain, &[]);
    assert!(
        binary_contains(&plain, SECRET),
        "without --encrypt-strings the literal must sit in the binary (sanity)"
    );
    let plain_out = run_stdout(&plain);
    assert_eq!(plain_out, SECRET, "baseline must print the literal");

    // Encrypted: identical output, but the plaintext is gone from the binary bytes.
    let enc = dir.join("enc");
    sondc(&src, &enc, &["--encrypt-strings"]);
    assert_eq!(
        run_stdout(&enc),
        plain_out,
        "--encrypt-strings must not change behaviour: same output, decrypted at runtime"
    );
    assert!(
        !binary_contains(&enc, SECRET),
        "--encrypt-strings must leave no plaintext of the literal in the binary"
    );
}

#[test]
fn flatten_preserves_behaviour_but_changes_the_binary() {
    let dir = tmp("flatten");
    // Prints "1234" and exits 0; behaviour must be identical with and without --flatten.
    let src = "fn main() -> i64 { print_int(1234)\n0 }\n";

    let plain = dir.join("plain");
    sondc(src, &plain, &[]);
    let plain_out = run_stdout(&plain);
    assert_eq!(plain_out, "1234", "sanity: the program prints 1234");

    let flat = dir.join("flat");
    sondc(src, &flat, &["--flatten"]);
    assert_eq!(
        run_stdout(&flat),
        plain_out,
        "--flatten must preserve behaviour exactly"
    );
    // It is not a no-op: the flattened code section differs from the plain one. (The exact opaque
    // predicate + dead-code bytes are asserted deterministically in the codegen unit tests, where
    // the emitted assembly is inspected directly rather than sniffed from a glibc-linked binary.)
    assert_ne!(
        std::fs::read(&plain).unwrap(),
        std::fs::read(&flat).unwrap(),
        "--flatten must actually change the emitted code, not silently do nothing"
    );
}

const LIB_NAMED: &str = "\
pub fn api_compute(a: i64, b: i64) -> i64 { secret_internal_routine(a) + b }
fn secret_internal_routine(x: i64) -> i64 { x + 100 }
";

#[test]
fn rename_internal_hides_internal_names_but_keeps_exported_ones() {
    let dir = tmp("rename");

    // Baseline: the internal routine's name is visible in the symbol table.
    let plain = dir.join("libplainr.so");
    sondc(LIB_NAMED, &plain, &["--shared"]);
    assert!(
        nm_symbols(&plain).contains("secret_internal_routine"),
        "sanity: without --rename-internal the internal name is present"
    );

    // --rename-internal ONLY (no --strip, so symbols still exist to inspect): the exported
    // api_compute stays, the internal name is gone (renamed to something meaningless).
    let renamed = dir.join("librenamed.so");
    sondc(LIB_NAMED, &renamed, &["--shared", "--rename-internal"]);
    assert!(
        nm_dynamic(&renamed).contains("api_compute"),
        "exported pub fn api_compute must survive --rename-internal in the dynamic table"
    );
    assert!(
        !nm_symbols(&renamed).contains("secret_internal_routine"),
        "the internal name must be renamed away, present nowhere in the symbol table"
    );
    // Still correct: api_compute(3, 4) = secret(3) + 4 = (3 + 100) + 4 = 107.
    assert_eq!(
        link_and_call(&dir, &renamed, "api_compute", "api_compute(3, 4)"),
        107,
        "--rename-internal must preserve behaviour: api_compute(3) = (3+100)*2 = 206"
    );
}

/// The HARD invariant of a plugin library: a shared library with many exported `api_*`
/// functions, built under FULL obfuscation (strip + encrypt-strings + flatten + rename-internal via
/// --obfuscate=2), must keep EVERY exported symbol in `nm -D` by name, while its internal symbols
/// are gone/renamed. Not one `api_*` may be dropped or renamed, or the program that loads it stops linking.
#[test]
fn full_obfuscation_preserves_every_exported_symbol_of_a_shared_lib() {
    let dir = tmp("abi");
    let n_exports = 57usize; // a realistic plugin API: dozens of exports

    // A library of `n_exports` exported `api_k` functions, each routing through two shared INTERNAL
    // helpers (so there is real internal structure to obfuscate) and a string literal (so
    // encrypt-strings has something to hide).
    let mut src = String::new();
    src.push_str("fn api_secret_core(x: i64) -> i64 { x + 7 }\n");
    src.push_str("fn api_secret_mix(a: i64, b: i64) -> i64 { api_secret_core(a) * 3 + b }\n");
    for k in 0..n_exports {
        src.push_str(&format!(
            "pub fn api_op_{k:02}(a: i64, b: i64) -> i64 {{ print(\"TAG_{k:02}_INTERNAL\")\napi_secret_mix(a, b) + {k} }}\n"
        ));
    }

    let lib = dir.join("libplugin_test.so");
    sondc(&src, &lib, &["--shared", "--obfuscate=2"]);

    // Every exported api_* symbol must be present by name in the dynamic symbol table.
    let dyn_syms = nm_dynamic(&lib);
    for k in 0..n_exports {
        let name = format!("api_op_{k:02}");
        assert!(
            dyn_syms.contains(&name),
            "exported `{name}` MUST survive full obfuscation in .dynsym (C ABI); nm -D:\n{dyn_syms}"
        );
    }

    // The internal helpers must NOT be exported, and (stripped + renamed) must appear nowhere.
    let all_syms = format!("{}\n{}", nm_symbols(&lib), dyn_syms);
    for internal in ["api_secret_core", "api_secret_mix"] {
        assert!(
            !all_syms.contains(internal),
            "internal `{internal}` must be stripped/renamed away, not in any symbol table"
        );
    }
    // And no plaintext tag leaked (encrypt-strings active).
    assert!(
        !binary_contains(&lib, "TAG_00_INTERNAL"),
        "string literals must be encrypted under full obfuscation"
    );

    // The library still links and runs: api_op_05(10, 1) = api_secret_mix(10,1) + 5
    //   = (api_secret_core(10)*3 + 1) + 5 = ((10+7)*3 + 1) + 5 = 51 + 1 + 5 = 57.
    assert_eq!(
        link_and_call(&dir, &lib, "api_op_05", "api_op_05(10, 1)"),
        57,
        "a fully obfuscated exported function must still run under the C ABI"
    );
}

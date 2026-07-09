// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0006 section 8: a pinned package carries two hashes and a grant.
//!
//! The contract hash covers the public interface only (`sondc::iface`); `deps.snd` may pin it next
//! to the implementation hash; `sond verify` recomputes both from the cache; and a build refuses a
//! function of a pinned module that performs an effect its `grants` block does not name.

use std::path::{Path, PathBuf};
use std::process::Command;

const PIN: &str = "5555555555555555555555555555555555555555555555555555555555555555";

/// A fresh directory for one case.
fn case_dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("package-contract")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The contract hash of a one-file module with this source.
fn iface_of(name: &str, src: &str) -> String {
    let d = case_dir(name);
    write(&d.join("m.snd"), src);
    sondc::iface::module_hash(&d).unwrap_or_else(|e| panic!("{name}: {e}"))
}

const BASE: &str = "\
// a small module
pub struct Pair { a: i64, b: i64 }

pub fn add(x: i64, y: i64) -> (r: i64)
    requires { x >= 0; y >= 0 }
    ensures { r >= x }
    effects [] {
    x + y
}

fn helper(n: i64) -> i64 { n * 2 }

pub fn twice(n: i64) -> i64 { helper(n) }
";

// ── (a) the contract hash ───────────────────────────────────────────────────────────────────

#[test]
fn a_change_to_a_body_keeps_the_contract_hash() {
    let base = iface_of("body-base", BASE);
    let other = iface_of("body-other", &BASE.replace("x + y", "y + x + 0").replace("helper(n) }", "helper(n) + 0 }"));
    assert_eq!(base, other);
}

#[test]
fn comments_whitespace_private_items_and_order_keep_the_contract_hash() {
    let base = iface_of("noise-base", BASE);
    let moved = "\
pub fn twice(n: i64) -> i64 { helper(n) }

// another comment, and a private helper more
fn helper(n: i64) -> i64 { n * 2 }
fn unused_private(q: i64) -> i64 effects [] { q }
fn private_too() -> i64 { 7 }

pub fn add(x:i64,y:i64)->(r:i64) requires{x>=0;y>=0} ensures{r>=x} effects [] { x + y }
pub   struct Pair {   a :  i64 ,  b: i64  }
";
    assert_eq!(base, iface_of("noise-moved", moved));
}

#[test]
fn a_change_to_a_signature_moves_the_contract_hash() {
    let base = iface_of("sig-base", BASE);
    for (name, src) in [
        ("sig-param-type", BASE.replace("pub fn add(x: i64, y: i64)", "pub fn add(x: i64, y: u8)")),
        ("sig-param-name", BASE.replace("pub fn add(x: i64, y: i64)", "pub fn add(x: i64, z: i64)").replace("x + y", "x + z").replace("y >= 0 }", "z >= 0 }")),
        ("sig-ret", BASE.replace("pub fn twice(n: i64) -> i64", "pub fn twice(n: i64) -> u8").replace("helper(n) }", "helper(n) as u8 }")),
        ("sig-field", BASE.replace("b: i64 }", "b: u8 }")),
        ("sig-new-pub", format!("{BASE}\npub fn more() -> i64 {{ 1 }}\n")),
        ("sig-private-made-pub", BASE.replace("fn helper", "pub fn helper")),
    ] {
        assert_ne!(base, iface_of(name, &src), "{name} must move the contract hash");
    }
}

#[test]
fn a_change_to_requires_ensures_or_effects_moves_the_contract_hash() {
    let base = iface_of("clause-base", BASE);
    for (name, src) in [
        ("clause-requires", BASE.replace("requires { x >= 0; y >= 0 }", "requires { x >= 1; y >= 0 }")),
        ("clause-ensures", BASE.replace("ensures { r >= x }", "ensures { r >= y }")),
        ("clause-ret-name", BASE.replace("-> (r: i64)", "-> (s: i64)").replace("r >= x", "s >= x")),
        ("clause-effects", BASE.replace("    ensures { r >= x }\n    effects [] {", "    ensures { r >= x } {")),
        ("clause-requires-gone", BASE.replace("    requires { x >= 0; y >= 0 }\n", "")),
    ] {
        assert_ne!(base, iface_of(name, &src), "{name} must move the contract hash");
    }
}

#[test]
fn the_canonical_text_is_versioned_sorted_and_parenthesised() {
    let d = case_dir("text");
    write(&d.join("m.snd"), BASE);
    let text = sondc::iface::module_text(&d).unwrap();
    assert_eq!(
        text,
        // Bytewise, `Pair` sorts before `add`.
        "sond-iface/1\n\
         struct Pair { a: i64, b: i64 }\n\
         fn add(x: i64, y: i64) -> (r: i64)\n\
         requires (x >= 0)\n\
         requires (y >= 0)\n\
         ensures (r >= x)\n\
         effects []\n\
         fn twice(n: i64) -> i64\n",
        "{text}"
    );
}

#[test]
fn test_files_and_wiring_lines_are_not_part_of_the_contract() {
    let a = case_dir("wiring-a");
    write(&a.join("m.snd"), BASE);
    let b = case_dir("wiring-b");
    write(&b.join("m.snd"), &format!("include \"any/strings.snd\"\n{BASE}"));
    write(&b.join("m_test.snd"), "pub fn only_in_tests() -> i64 { 1 }\n");
    assert_eq!(sondc::iface::module_hash(&a).unwrap(), sondc::iface::module_hash(&b).unwrap());
}

#[test]
fn sond_iface_hash_prints_the_contract_hash_of_a_directory_or_a_file() {
    let d = case_dir("cli");
    write(&d.join("m.snd"), BASE);
    let want = format!("sond:sha256:{}\n", sondc::iface::module_hash(&d).unwrap());
    for target in [d.clone(), d.join("m.snd")] {
        let out = Command::new(env!("CARGO_BIN_EXE_sond")).arg("iface-hash").arg(&target).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), want);
    }
    let text = Command::new(env!("CARGO_BIN_EXE_sond")).args(["iface-hash", "--text"]).arg(&d).output().unwrap();
    assert!(String::from_utf8_lossy(&text.stdout).starts_with("sond-iface/1\n"));
}

// ── (b) deps.snd carries both hashes ────────────────────────────────────────────────────────

#[test]
fn a_use_line_may_pin_a_contract_after_its_hash() {
    let src = format!(
        "use strings = sond:sha256:{h} contract sond:sha256:{PIN}\n    from \"github.com/x/strings@1\"\n    grants {{ Net, FS }}\n\
         use json = sond:sha256:{h}\n",
        h = "a".repeat(64)
    );
    let d = sondc::deps::parse_deps(&src).unwrap();
    let s = &d.entries["strings"];
    assert_eq!(s.contract.as_deref(), Some(PIN));
    assert_eq!(s.line, 1);
    assert_eq!(s.granted().into_iter().collect::<Vec<_>>(), vec!["FS".to_string(), "Net".to_string()]);
    let j = &d.entries["json"];
    assert_eq!(j.contract, None);
    assert_eq!(j.line, 4);
    assert!(j.granted().is_empty());
}

#[test]
fn a_malformed_contract_or_grant_is_refused() {
    let h = "a".repeat(64);
    for bad in [
        format!("use s = sond:sha256:{h} contract sond:sha256:abc\n"),
        format!("use s = sond:sha256:{h} contract\n"),
        format!("use s = sond:sha256:{h} pin sond:sha256:{PIN}\n"),
        format!("use s = sond:sha256:{h} contract sond:sha256:{PIN} extra\n"),
        format!("use s = sond:sha256:{h}\n    grants {{ Db(users) }}\n"),
        format!("use s = sond:sha256:{h}\n    grants Net\n"),
    ] {
        assert!(sondc::deps::parse_deps(&bad).is_err(), "must be refused:\n{bad}");
    }
}

/// A cache with one module in it, at `<cache>/pkg/<hash>`; returns (cache root, hash, module dir).
fn cache_with(dir: &Path, module_src: &str) -> (PathBuf, String, PathBuf) {
    let staging = dir.join("staging");
    write(&staging.join("m.snd"), module_src);
    let hash = sondc::deps::canonical_hash(&staging).unwrap();
    let cache = dir.join("cache");
    let module = cache.join("pkg").join(&hash);
    write(&module.join("m.snd"), module_src);
    (cache, hash, module)
}

fn sond_verify(dir: &Path, cache: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sond"))
        .arg("verify")
        .arg(dir.join("deps.snd"))
        .env("SOND_CACHE", cache)
        .output()
        .unwrap();
    (
        out.status.success(),
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
    )
}

#[test]
fn sond_verify_accepts_a_module_whose_both_hashes_match() {
    let d = case_dir("verify-ok");
    let (cache, hash, module) = cache_with(&d, BASE);
    let iface = sondc::iface::module_hash(&module).unwrap();
    write(&d.join("deps.snd"), &format!("use m = sond:sha256:{hash} contract sond:sha256:{iface}\n    grants {{}}\n"));
    let (ok, said) = sond_verify(&d, &cache);
    assert!(ok, "{said}");
    assert!(said.contains("every module matches"), "{said}");
}

#[test]
fn sond_verify_refuses_a_module_whose_contract_changed() {
    let d = case_dir("verify-contract");
    let (cache, hash, _) = cache_with(&d, BASE);
    write(&d.join("deps.snd"), &format!("use m = sond:sha256:{hash} contract sond:sha256:{PIN}\n    grants {{}}\n"));
    let (ok, said) = sond_verify(&d, &cache);
    assert!(!ok, "{said}");
    assert!(said.contains("the contract changed") && said.contains(PIN) && said.contains("on purpose"), "{said}");
}

#[test]
fn sond_verify_refuses_a_module_whose_bytes_changed() {
    let d = case_dir("verify-bytes");
    let (cache, hash, module) = cache_with(&d, BASE);
    write(&module.join("m.snd"), &BASE.replace("x + y", "x - y"));
    write(&d.join("deps.snd"), &format!("use m = sond:sha256:{hash}\n    grants {{}}\n"));
    let (ok, said) = sond_verify(&d, &cache);
    assert!(!ok && said.contains("does not match"), "{said}");
}

#[test]
fn sond_verify_names_the_contract_of_a_module_that_pins_none() {
    let d = case_dir("verify-unpinned");
    let (cache, hash, module) = cache_with(&d, BASE);
    let iface = sondc::iface::module_hash(&module).unwrap();
    write(&d.join("deps.snd"), &format!("use m = sond:sha256:{hash}\n    grants {{}}\n"));
    let (ok, said) = sond_verify(&d, &cache);
    assert!(ok, "{said}");
    assert!(said.contains(&iface), "{said}");
}

// ── (c) grants ──────────────────────────────────────────────────────────────────────────────

/// Builds a program that includes the cached module, governed by a `deps.snd` with `use_line`
/// (whose `{hash}` is replaced) and `grants`.
fn build_with(name: &str, module_src: &str, extra: &str, grants: &str) -> (bool, String) {
    let d = case_dir(name);
    let (cache, hash, _) = cache_with(&d, module_src);
    write(
        &d.join("deps.snd"),
        &format!("use m = sond:sha256:{hash}{extra}\n    from \"github.com/x/m@1\"\n    grants {grants}\n"),
    );
    let prog = d.join("main.snd");
    write(&prog, &format!("include \"cache/pkg/{hash}/m.snd\"\n\nfn main() -> i64 {{ 0 }}\n"));
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&prog)
        .arg("-o")
        .arg(d.join("main"))
        .env("SOND_CACHE", &cache)
        .output()
        .unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stderr).to_string())
}

const NET_MODULE: &str = "\
fn raw_send(c: Cap[Net], n: i64) -> i64 effects [Net] { n }

pub fn send(c: Cap[Net], n: i64) -> i64 { raw_send(c, n) }

pub fn pure_one() -> i64 effects [] { 1 }
";

#[test]
fn a_pinned_module_that_performs_an_ungranted_effect_is_refused() {
    let (ok, said) = build_with("grant-missing", NET_MODULE, "", "{}");
    assert!(!ok, "{said}");
    // Named: the module, the function, the effect. `send` declares nothing: what it performs is
    // reached through `raw_send`.
    assert!(said.contains("`send`") && said.contains("`m`") && said.contains("`Net`"), "{said}");
    assert!(said.contains("`raw_send`"), "{said}");
    assert!(!said.contains("`pure_one`"), "{said}");
}

#[test]
fn a_pinned_module_whose_effects_are_granted_builds() {
    let (ok, said) = build_with("grant-ok", NET_MODULE, "", "{ Net }");
    assert!(ok, "{said}");
}

#[test]
fn a_grant_of_another_effect_does_not_cover_this_one() {
    let (ok, said) = build_with("grant-other", NET_MODULE, "", "{ FS }");
    assert!(!ok && said.contains("`Net`"), "{said}");
}

#[test]
fn an_empty_grants_block_admits_a_pure_module() {
    let (ok, said) = build_with("grant-pure", "pub fn one() -> i64 { 1 }\nfn two() -> i64 effects [] { 2 }\n", "", "{}");
    assert!(ok, "{said}");
}

#[test]
fn the_program_outside_the_module_is_not_held_to_its_grants() {
    let d = case_dir("grant-outside");
    let (cache, hash, _) = cache_with(&d, "pub fn one() -> i64 { 1 }\n");
    write(&d.join("deps.snd"), &format!("use m = sond:sha256:{hash}\n    grants {{}}\n"));
    let prog = d.join("main.snd");
    write(
        &prog,
        &format!(
            "include \"cache/pkg/{hash}/m.snd\"\n\nfn mine(c: Cap[Net]) -> i64 effects [Net] {{ one() }}\n\nfn main() -> i64 {{ one() }}\n"
        ),
    );
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&prog)
        .arg("-o")
        .arg(d.join("main"))
        .env("SOND_CACHE", &cache)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_build_against_a_module_whose_contract_changed_is_refused() {
    let (ok, said) = build_with("grant-contract", NET_MODULE, &format!(" contract sond:sha256:{PIN}"), "{ Net }");
    assert!(!ok, "{said}");
    assert!(said.contains("contract") && said.contains(PIN) && said.contains("on purpose"), "{said}");
}

#[test]
fn a_build_against_a_module_whose_contract_holds_builds() {
    let d = case_dir("grant-contract-ok-probe");
    write(&d.join("m.snd"), NET_MODULE);
    let iface = sondc::iface::module_hash(&d).unwrap();
    let (ok, said) = build_with("grant-contract-ok", NET_MODULE, &format!(" contract sond:sha256:{iface}"), "{ Net }");
    assert!(ok, "{said}");
}

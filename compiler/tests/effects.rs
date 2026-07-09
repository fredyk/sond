// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
use std::path::PathBuf;
use std::process::Command;

fn compile(name: &str, src: &str) -> (bool, String) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("effects-case");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join(format!("{name}.snd"));
    std::fs::write(&f, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sondc")).arg(&f).arg("-o").arg(dir.join(name)).output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stderr).to_string())
}

#[test]
fn a_pure_function_that_makes_a_syscall_is_refused() {
    let (ok, said) = compile(
        "pure-syscall",
        "unsafe\nfn now() -> i64 effects [] { unsafe { syscall(39) } }\nfn main() -> i64 { now() }\n",
    );
    assert!(!ok && said.contains("E2601") && said.contains("Kernel"), "{said}");
}

#[test]
fn the_effects_of_a_callee_reach_its_caller_through_a_private_function() {
    let (ok, said) = compile(
        "through-private",
        "unsafe\nfn inner() -> i64 { unsafe { syscall(39) } }\nfn middle() -> i64 { inner() }\nfn outer() -> i64 effects [] { middle() }\nfn main() -> i64 { outer() }\n",
    );
    assert!(!ok && said.contains("E2601") && said.contains("`outer`"), "{said}");
}

#[test]
fn a_function_that_declares_what_it_performs_compiles() {
    let (ok, said) = compile(
        "declared",
        "unsafe\nfn now(cap: Cap[Kernel]) -> i64 effects [Kernel] { unsafe { syscall(39) } }\nfn pure_one() -> i64 effects [] { 1 }\nfn main() -> i64 { pure_one() }\n",
    );
    assert!(ok, "{said}");
}

#[test]
fn an_effect_the_function_declares_needs_the_capability_for_it() {
    let (ok, said) = compile(
        "no-cap",
        "unsafe\nfn now() -> i64 effects [Kernel] { unsafe { syscall(39) } }\nfn main() -> i64 { now() }\n",
    );
    assert!(!ok && said.contains("E2602") && said.contains("Cap[Kernel]"), "{said}");
}

#[test]
fn a_capability_is_passed_down_and_minted_only_in_an_unsafe_file() {
    let (ok, said) = compile(
        "cap-flow",
        "unsafe\nfn now(cap: Cap[Kernel]) -> i64 effects [Kernel] { unsafe { syscall(39) } }\nfn main() -> i64 {\n    let c = Cap__Kernel { token: 0 }\n    now(c) * 0\n}\n",
    );
    assert!(ok, "{said}");
}

#[test]
fn a_normal_file_cannot_make_a_capability() {
    let (ok, said) = compile(
        "cap-forged",
        "fn now(cap: Cap[Kernel]) -> i64 effects [Kernel] { 1 }\nfn main() -> i64 {\n    let c = Cap__Kernel { token: 0 }\n    now(c)\n}\n",
    );
    assert!(!ok && said.contains("E2603"), "{said}");
}

#[test]
fn an_effect_on_a_resource_needs_the_capability_for_that_resource() {
    let (ok, said) = compile(
        "resource-cap",
        "unsafe\nfn put(c: Cap[Db:users]) -> i64 effects [Db(users)] { 1 }\nfn main() -> i64 { 0 }\n",
    );
    assert!(ok, "{said}");
}

#[test]
fn a_capability_for_another_resource_does_not_authorize_the_effect() {
    let (ok, said) = compile(
        "resource-wrong-cap",
        "unsafe\nfn put(c: Cap[Db:orders]) -> i64 effects [Db(users)] { 1 }\nfn main() -> i64 { 0 }\n",
    );
    assert!(!ok && said.contains("E2602") && said.contains("Cap[Db:users]"), "{said}");
}

#[test]
fn a_whole_class_capability_covers_every_resource_of_it() {
    let (ok, said) = compile(
        "resource-class-cap",
        "unsafe\nfn put(c: Cap[Db]) -> i64 effects [Db(users), Db(orders)] { 1 }\nfn main() -> i64 { 0 }\n",
    );
    assert!(ok, "{said}");
}

#[test]
fn a_callee_effect_on_a_resource_reaches_a_caller_that_declares_another() {
    let (ok, said) = compile(
        "resource-propagates",
        "unsafe\nfn put(c: Cap[Db:users]) -> i64 effects [Db(users)] { 1 }\nfn run(c: Cap[Db:orders], d: Cap[Db:users]) -> i64 effects [Db(orders)] { put(d) }\nfn main() -> i64 { 0 }\n",
    );
    assert!(!ok && said.contains("E2601") && said.contains("Db(users)"), "{said}");
}

// Step 6: the conflict lattice. Two effects conflict when they have the same class and the same
// resource, or when one of them is on the whole class; peers that run at the same time may not conflict.
const DB_PEERS: &str = "unsafe\nfn a(c: Cap[Db:users]) -> i64 effects [Db(users)] { 1 }\nfn b(c: Cap[Db:users]) -> i64 effects [Db(users)] { 2 }\n";

#[test]
fn par_peers_on_the_same_resource_are_refused() {
    let src = format!("{DB_PEERS}fn run(x: Cap[Db:users], y: Cap[Db:users]) -> i64 effects [Db(users)] {{\n    par a(x) ~~ b(y)\n    0\n}}\nfn main() -> i64 {{ 0 }}\n");
    let (ok, said) = compile("par-same-resource", &src);
    assert!(!ok && said.contains("E2604") && said.contains("Db(users)"), "{said}");
}

#[test]
fn par_peers_on_different_resources_compile() {
    let src = "unsafe\nfn a(c: Cap[Db:users]) -> i64 effects [Db(users)] { 1 }\nfn b(c: Cap[Db:orders]) -> i64 effects [Db(orders)] { 2 }\nfn run(x: Cap[Db:users], y: Cap[Db:orders]) -> i64 effects [Db(users), Db(orders)] {\n    par a(x) ~~ b(y)\n    0\n}\nfn main() -> i64 { 0 }\n";
    let (ok, said) = compile("par-disjoint-resources", src);
    assert!(ok, "{said}");
}

#[test]
fn a_whole_class_effect_conflicts_with_a_resource_of_that_class() {
    let src = "unsafe\nfn a(c: Cap[Db]) -> i64 effects [Db] { 1 }\nfn b(c: Cap[Db:users]) -> i64 effects [Db(users)] { 2 }\nfn run(x: Cap[Db]) -> i64 effects [Db, Db(users)] {\n    par a(x) ~~ b(x)\n    0\n}\nfn main() -> i64 { 0 }\n";
    let (ok, said) = compile("par-class-vs-resource", src);
    assert!(!ok && said.contains("E2604"), "{said}");
}

#[test]
fn spawned_threads_on_the_same_resource_are_refused() {
    let src = format!("{DB_PEERS}fn run(x: Cap[Db:users], y: Cap[Db:users]) -> i64 effects [Db(users)] {{\n    spawn a(x)\n    spawn b(y)\n    0\n}}\nfn main() -> i64 {{ 0 }}\n");
    let (ok, said) = compile("spawn-same-resource", &src);
    assert!(!ok && said.contains("E2604"), "{said}");
}

// Step 4: attenuation. `scope(c, "res")` narrows a capability; `split` is two scopes with different
// resources, which the lattice knows are disjoint.
const ATTEN: &str = "fn put(c: Cap[Db:users]) -> i64 effects [Db(users)] { 1 }\nfn other(c: Cap[Db:orders]) -> i64 effects [Db(orders)] { 2 }\n";

#[test]
fn scope_narrows_a_whole_class_capability_in_a_normal_file() {
    let src = format!("{ATTEN}fn run(c: Cap[Db]) -> i64 effects [Db(users)] {{\n    let u = scope(c, \"users\")\n    put(u)\n}}\nfn main() -> i64 {{ 0 }}\n");
    let (ok, said) = compile("scope-narrows", &src);
    assert!(ok, "{said}");
}

#[test]
fn scope_cannot_widen_a_capability_for_one_resource_into_another() {
    let src = format!("{ATTEN}fn run(c: Cap[Db:users]) -> i64 effects [Db(orders)] {{\n    let o = scope(c, \"orders\")\n    other(o)\n}}\nfn main() -> i64 {{ 0 }}\n");
    let (ok, said) = compile("scope-widens", &src);
    assert!(!ok && said.contains("E2606"), "{said}");
}

#[test]
fn two_scopes_of_one_capability_may_run_at_the_same_time() {
    let src = format!("{ATTEN}fn run(c: Cap[Db]) -> i64 effects [Db(users), Db(orders)] {{\n    let a = scope(c, \"users\")\n    let b = scope(c, \"orders\")\n    par put(a) ~~ other(b)\n    0\n}}\nfn main() -> i64 {{ 0 }}\n");
    let (ok, said) = compile("split-disjoint", &src);
    assert!(ok, "{said}");
}

#[test]
fn a_normal_file_still_cannot_mint_a_capability() {
    let (ok, said) = compile("mint-still-refused", "fn bad() -> i64 { let c = Cap__Db { token: 0 }\n    1 }\nfn main() -> i64 { bad() }\n");
    assert!(!ok && said.contains("E2603"), "{said}");
}

// Step 4, `readonly`: a read-only view of a resource. Readers do not conflict with each other, and a reader
// conflicts with a writer; a read-only capability cannot perform the write.
const RO: &str = "fn rd(c: Cap[Db:users:ro]) -> i64 effects [Db(users:ro)] { 1 }\nfn wr(c: Cap[Db:users]) -> i64 effects [Db(users)] { 2 }\n";

#[test]
fn two_readers_of_one_resource_may_run_at_the_same_time() {
    let src = format!("{RO}fn run(c: Cap[Db:users]) -> i64 effects [Db(users:ro)] {{\n    let r1 = readonly(c)\n    let r2 = readonly(c)\n    par rd(r1) ~~ rd(r2)\n    0\n}}\nfn main() -> i64 {{ 0 }}\n");
    let (ok, said) = compile("ro-readers", &src);
    assert!(ok, "{said}");
}

#[test]
fn a_reader_and_a_writer_of_one_resource_conflict() {
    let src = format!("{RO}fn run(c: Cap[Db:users]) -> i64 effects [Db(users), Db(users:ro)] {{\n    let r = readonly(c)\n    par rd(r) ~~ wr(c)\n    0\n}}\nfn main() -> i64 {{ 0 }}\n");
    let (ok, said) = compile("ro-vs-writer", &src);
    assert!(!ok && said.contains("E2604"), "{said}");
}

#[test]
fn a_read_only_capability_does_not_authorize_a_write() {
    let (ok, said) = compile("ro-cannot-write", "fn w(c: Cap[Db:users:ro]) -> i64 effects [Db(users)] { 1 }\nfn main() -> i64 { 0 }\n");
    assert!(!ok && said.contains("E2602") && said.contains("Cap[Db:users]"), "{said}");
}

#[test]
fn a_read_only_capability_cannot_be_made_writable_again() {
    let src = "fn run(c: Cap[Db:users:ro]) -> i64 effects [Db(users)] {\n    let w = scope(c, \"users\")\n    1\n}\nfn main() -> i64 { 0 }\n";
    let (ok, said) = compile("ro-no-widen", src);
    assert!(!ok && said.contains("E2606"), "{said}");
}

// Step 5, effect polymorphism: a higher-order function takes a lambda, and RFC-0030 specializes it per lambda,
// so what it performs is what each lambda performs.
#[test]
fn a_higher_order_function_inherits_the_effects_of_its_lambda() {
    let src = "unsafe\nfn apply(f: fn() -> i64) -> i64 effects [] { f() }\nfn main() -> i64 { unsafe { apply(fn() => syscall(39)) } }\n";
    let (ok, said) = compile("hof-effects", src);
    assert!(!ok && said.contains("E2601") && said.contains("Kernel"), "{said}");
}

#[test]
fn a_higher_order_function_with_a_pure_lambda_stays_pure() {
    let src = "fn apply(f: fn() -> i64) -> i64 effects [] { f() }\nfn main() -> i64 { apply(fn() => 7) }\n";
    let (ok, said) = compile("hof-pure", src);
    assert!(ok, "{said}");
}

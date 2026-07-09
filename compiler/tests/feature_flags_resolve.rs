// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Conditional compilation by feature flags: the resolver side.
//!
//! Gating an `include` is how a program alternates files: include implementation A with a feature,
//! implementation B without it. The excluded include is never spliced, so its code never reaches
//! the compiler at all. Features are declared with a top-level `feature NAME;` (collected from the
//! whole include tree), and gating an include on a name nothing declares is a compile error.

use sondc::resolve::resolve_includes_scoped_located_with_features;
use sondc::scratch::Scratch;
use std::collections::HashSet;
use std::path::Path;

fn features(names: &[&str]) -> HashSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

fn resolve(entry: &Path, active: &[&str]) -> std::io::Result<sondc::resolve::ResolvedProgram> {
    resolve_includes_scoped_located_with_features(entry, &features(active))
}

#[test]
fn an_include_alternates_by_feature() {
    let root = Scratch::new("sond_ff_alt");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("premium.snd"), "fn impl_marker() -> i64 { 111 }\n").unwrap();
    std::fs::write(root.join("generic.snd"), "fn impl_marker() -> i64 { 222 }\n").unwrap();
    let entry = root.join("main.snd");
    std::fs::write(
        &entry,
        "feature premium;\n\
         #[feature(premium)]\n\
         include \"premium.snd\"\n\
         #[feature(!premium)]\n\
         include \"generic.snd\"\n\
         fn main() -> i64 { impl_marker() }\n",
    )
    .unwrap();

    let on = resolve(&entry, &["premium"]).expect("resolves with the feature");
    assert!(on.src.contains("111"), "the premium impl is spliced in:\n{}", on.src);
    assert!(!on.src.contains("222"), "the generic impl is NOT spliced in:\n{}", on.src);

    let off = resolve(&entry, &[]).expect("resolves without the feature");
    assert!(off.src.contains("222"), "the generic impl is spliced in:\n{}", off.src);
    assert!(!off.src.contains("111"), "the premium impl is NOT spliced in:\n{}", off.src);
}

#[test]
fn declared_features_are_collected_from_the_tree() {
    let root = Scratch::new("sond_ff_decl");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("lib.snd"), "feature beta;\nfn helper() -> i64 { 1 }\n").unwrap();
    let entry = root.join("main.snd");
    std::fs::write(
        &entry,
        "feature premium;\ninclude \"lib.snd\"\nfn main() -> i64 { helper() }\n",
    )
    .unwrap();
    let rp = resolve(&entry, &[]).expect("resolves");
    assert!(rp.declared_features.contains("premium"), "entry declaration collected");
    assert!(rp.declared_features.contains("beta"), "included-file declaration collected");
}

#[test]
fn an_undeclared_include_gate_is_an_error() {
    let root = Scratch::new("sond_ff_bad");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.snd"), "fn a() -> i64 { 1 }\n").unwrap();
    let entry = root.join("main.snd");
    std::fs::write(
        &entry,
        "#[feature(typo)]\ninclude \"a.snd\"\nfn main() -> i64 { 0 }\n",
    )
    .unwrap();
    let err = match resolve(&entry, &[]) {
        Ok(_) => panic!("a gate on an undeclared feature must be refused"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("typo"), "the error names the undeclared feature: {err}");
}

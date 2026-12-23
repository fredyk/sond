// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Gives the compiler an identity that does not depend on the machine that built it: the SHA-256
//! of its own sources (every file under `src/`, by relative path, plus `Cargo.toml`). Two builds
//! from the same sources, for any host, have the same identity, and any change to the compiler
//! changes it. A prebuilt library archive is keyed on it (`src/pkg.rs`), so an archive written
//! by one compiler is never taken by another.

#[allow(dead_code)]
#[path = "src/sha256.rs"]
mod sha256;

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let mut all = Vec::new();
    files(&root.join("src"), &mut all);
    all.push(root.join("Cargo.toml"));
    let mut rel: Vec<(String, PathBuf)> = all
        .into_iter()
        .map(|p| {
            let r = p.strip_prefix(&root).expect("under the crate").to_string_lossy().replace('\\', "/");
            (r, p)
        })
        .collect();
    rel.sort();
    let mut material = Vec::new();
    for (r, p) in &rel {
        let bytes = std::fs::read(p).expect("a source file reads");
        material.extend_from_slice(r.as_bytes());
        material.push(0);
        material.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        material.extend_from_slice(&bytes);
    }
    println!("cargo:rustc-env=SONDC_SOURCE_HASH={}", sha256::hex(&sha256::sha256(&material)));
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
}

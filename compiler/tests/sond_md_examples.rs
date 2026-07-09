// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `Sond.md`, the compact reference that `tools/build-docs.sh` bundles from the marked regions of
//! the docs, is the only language knowledge a model may get before it writes Sond. A model copies
//! its examples, so every example in it must be a program the compiler accepts: each ```sond block
//! of the bundle is a whole program, compiled here by the real `sondc` and RUN, and it must exit 0.
//! A snippet that only shows a construct goes inline, in backticks, not in a ```sond block.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn scratch() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sond-md-examples-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    // `include` finds the standard library by walking up from the program's directory to a `lib/`.
    std::os::unix::fs::symlink(repo_root().join("lib"), dir.join("lib"))
        .expect("the scratch directory must link the lib");
    dir
}

/// Builds the bundle exactly as a release does, into `dir`, and returns its text.
fn build_bundle(dir: &Path) -> String {
    let out_path = dir.join("Sond.md");
    let out = Command::new("bash")
        .arg(repo_root().join("tools/build-docs.sh"))
        .env("SOND_MD_OUT", &out_path)
        .output()
        .expect("bash must be runnable");
    assert!(
        out.status.success(),
        "tools/build-docs.sh must build the bundle:\n{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    std::fs::read_to_string(&out_path).expect("the bundle must be readable")
}

/// The body of every ```sond block, in order.
fn sond_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        match current.as_mut() {
            None if line.trim_end() == "```sond" => current = Some(String::new()),
            None => {}
            Some(_) if line.trim_end() == "```" => blocks.push(current.take().unwrap()),
            Some(body) => {
                body.push_str(line);
                body.push('\n');
            }
        }
    }
    assert!(current.is_none(), "a ```sond block of the bundle is never closed");
    blocks
}

#[test]
fn every_example_in_the_bundle_compiles_and_exits_zero() {
    let dir = scratch();
    let blocks = sond_blocks(&build_bundle(&dir));
    assert!(!blocks.is_empty(), "the bundle must teach by example: it has no ```sond block");
    let mut failures = Vec::new();
    for (i, src) in blocks.iter().enumerate() {
        let snd = dir.join(format!("example_{i}.snd"));
        let bin = dir.join(format!("example_{i}.bin"));
        std::fs::write(&snd, src).expect("the example must be writable");
        let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
            .arg(&snd)
            .arg("-o")
            .arg(&bin)
            .output()
            .expect("sondc must be runnable");
        if !out.status.success() {
            failures.push(format!(
                "example {} is refused by sondc:\n{src}\n{}{}",
                i + 1,
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout)
            ));
            continue;
        }
        let run = Command::new(&bin).output().expect("the example must run");
        if run.status.code() != Some(0) {
            failures.push(format!(
                "example {} compiles but exits with {:?}, not 0:\n{src}",
                i + 1,
                run.status.code()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

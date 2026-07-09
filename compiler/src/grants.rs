// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0006 section 8, point 2: a pinned module performs only what `deps.snd` grants it.
//!
//! A function belongs to a pinned module when the file it is written in lies inside that module's
//! directory in the package cache (`<cache>/pkg/<hash>`): what the module IS is its bytes, and the
//! bytes live there, however the program reached them. For every such function the effects it
//! declares and those of everything it calls (`effects::performed_effects`) must each be named in
//! the module's `grants` block; an effect on one resource, `Db(users)`, is granted by its class,
//! `Db`. An empty block means the module is pure.
//!
//! The same pass holds a module to its pinned contract: when the program builds against a module
//! whose `use` line carries `contract sond:sha256:..`, the interface of the cached module must
//! still hash to it (`crate::iface`).

use crate::ast::{Function, Signature};
use crate::deps::{DepEntry, module_dir, parse_deps};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One `use` entry with the place its module occupies in the cache.
pub struct Pin {
    pub entry: DepEntry,
    pub dir: PathBuf,
}

/// The pins of the `deps.snd` that governs a program.
pub struct Pins {
    deps_path: PathBuf,
    text: String,
    pins: Vec<Pin>,
}

impl Pins {
    /// The pins of the nearest `deps.snd` above `entry`, with their modules in the cache rooted at
    /// `cache_root`. `Ok(None)` when no `deps.snd` governs the entry; an error when one does and
    /// cannot be read.
    pub fn load(entry: &Path, cache_root: &Path) -> Result<Option<Pins>, String> {
        let abs = std::path::absolute(entry).unwrap_or_else(|_| entry.to_path_buf());
        let Some(start) = abs.parent() else {
            return Ok(None);
        };
        let Some(deps_path) = crate::deps::find_deps_file(start) else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(&deps_path)
            .map_err(|e| format!("cannot read {}: {e}", deps_path.display()))?;
        let deps = parse_deps(&text).map_err(|e| format!("{}: {e}", deps_path.display()))?;
        let mut pins: Vec<Pin> = deps
            .entries
            .into_values()
            .map(|entry| {
                let dir = module_dir(cache_root, &entry.hash);
                let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
                Pin { entry, dir }
            })
            .collect();
        pins.sort_by_key(|p| p.entry.line);
        Ok(Some(Pins {
            deps_path,
            text,
            pins,
        }))
    }

    /// [`Pins::load`] over the user's package cache (`$SOND_CACHE`, else `~/.cache/sond`).
    pub fn for_entry(entry: &Path) -> Result<Option<Pins>, String> {
        match crate::deps::cache_root() {
            Some(root) => Self::load(entry, &root),
            None => Ok(None),
        }
    }

    /// What a build that depends on these pins must be keyed on: the ledger itself.
    pub fn key(&self) -> &str {
        &self.text
    }

    /// The pinned module a file belongs to.
    pub fn module_of(&self, file: &Path) -> Option<&Pin> {
        self.index_of(file).map(|i| &self.pins[i])
    }

    fn index_of(&self, file: &Path) -> Option<usize> {
        let file = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        self.pins.iter().position(|p| file.starts_with(&p.dir))
    }
}

/// The class an effect belongs to: `Db(users)` is `Db`.
fn class_of(effect: &str) -> &str {
    effect.split_once('(').map(|(c, _)| c).unwrap_or(effect).trim()
}

/// Refuses the program when a function written in a pinned module performs an effect the module is
/// not granted, or when a pinned module's interface no longer matches its pinned contract.
/// `file_of` maps a declaration's line in the program to the file it was written in.
pub fn check(
    pins: &Pins,
    funcs: &[Function],
    externs: &[Signature],
    file_of: &dyn Fn(u32) -> Option<PathBuf>,
) -> Result<(), String> {
    // Which module each function belongs to, by index into `pins.pins`.
    let mut owned: Vec<(usize, &Function)> = Vec::new();
    for f in funcs.iter().filter(|f| !f.is_test && !f.is_harness) {
        let Some(file) = file_of(f.origin.line) else {
            continue;
        };
        if let Some(idx) = pins.index_of(&file) {
            owned.push((idx, f));
        }
    }
    if owned.is_empty() {
        return Ok(());
    }
    let mut errors: Vec<String> = Vec::new();
    let performed = crate::effects::performed_effects(funcs, externs);
    for (idx, f) in &owned {
        let pin = &pins.pins[*idx];
        let granted = pin.entry.granted();
        let mut effects: BTreeSet<&str> = performed
            .get(&f.name)
            .map(|s| s.iter().map(String::as_str).collect())
            .unwrap_or_default();
        if f.declares_effects {
            effects.extend(f.effects.iter().map(String::as_str));
        }
        // One line per (function, class), whatever resources of the class it touches.
        let missing: BTreeSet<&str> = effects
            .into_iter()
            .map(class_of)
            .filter(|c| !granted.contains(*c))
            .collect();
        for class in missing {
            errors.push(format!(
                "function `{}` of the pinned module `{}` performs `{class}`, which {} does not grant \
                 it (`grants {}`): grant it on purpose, `grants {{ {} }}`, or pin a module that does \
                 not need it",
                f.name,
                pin.entry.name,
                pins.deps_path.display(),
                pin.entry.grants,
                granted
                    .iter()
                    .map(String::as_str)
                    .chain(std::iter::once(class))
                    .collect::<BTreeSet<&str>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    let used: BTreeSet<usize> = owned.iter().map(|(i, _)| *i).collect();
    for idx in used {
        let pin = &pins.pins[idx];
        let Some(pinned) = &pin.entry.contract else {
            continue;
        };
        match crate::iface::module_hash(&pin.dir) {
            Ok(now) if now == *pinned => {}
            Ok(now) => errors.push(format!(
                "the contract of the pinned module `{}` changed: {} pins contract sond:sha256:{pinned} \
                 and its interface now hashes to sond:sha256:{now}; review the new interface \
                 (`sond iface-hash --text {}`) and change the pin on purpose",
                pin.entry.name,
                pins.deps_path.display(),
                pin.dir.display()
            )),
            Err(e) => errors.push(format!(
                "the pinned module `{}` has a contract pin and its interface cannot be read: {e}",
                pin.entry.name
            )),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

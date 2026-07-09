// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0031 section 4: a method added to, or replacing one of, a struct written in another file.
//!
//! Methods are free functions named `Type_method`, so a file that never wrote `struct Shape` can
//! still write `impl Shape { fn area(..) }`. That is allowed on any `pub` struct that its own file did
//! not close with `const`, and a method of the same name written there REPLACES the one of the
//! struct's file, for the whole program. A `const fn` cannot be replaced from another file, and
//! two other files cannot both replace the same method: neither would be the one that wins.
//! Inside the file that declares the struct nothing here applies.

use crate::ast::*;
use std::collections::HashMap;

/// The struct that owns the method `name` (the longest struct name followed by `_`), with the
/// method's own name.
fn owner<'a>(name: &'a str, structs: &'a HashMap<&str, &StructDef>) -> Option<(&'a StructDef, &'a str)> {
    structs
        .iter()
        .filter_map(|(s, def)| {
            let rest = name.strip_prefix(*s)?.strip_prefix('_')?;
            (!rest.is_empty()).then_some((*def, rest))
        })
        .max_by_key(|(def, _)| def.name.len())
}

/// Applies the extensions: drops every method that another file replaces, and refuses an
/// extension the struct's file did not allow. `file_of` names the file a spliced line came from.
pub fn resolve(
    funcs: &mut Vec<Function>,
    structs: &[StructDef],
    file_of: &dyn Fn(u32) -> Option<String>,
) -> Result<(), String> {
    let by_name: HashMap<&str, &StructDef> = structs.iter().map(|s| (s.name.as_str(), s)).collect();
    let files: Vec<Option<String>> = funcs
        .iter()
        .map(|f| if f.origin.line == 0 { None } else { file_of(f.origin.line) })
        .collect();
    let mut dropped = vec![false; funcs.len()];
    // method name -> (file, index) of the extension that replaces it
    let mut winners: HashMap<&str, (String, usize)> = HashMap::new();
    for (i, f) in funcs.iter().enumerate() {
        let Some(file) = files[i].clone() else { continue };
        let Some((def, method)) = owner(&f.name, &by_name) else { continue };
        if def.origin.line == 0 {
            continue;
        }
        let Some(home) = file_of(def.origin.line) else { continue };
        if home == file {
            continue;
        }
        if def.origin.is_const {
            return Err(format!(
                "struct `{}` is `const` in {home}: {file} cannot add or replace its method `{method}`",
                def.name
            ));
        }
        if def.vis != Visibility::Pub {
            return Err(format!(
                "struct `{}` is not `pub` in {home}: {file} cannot add or replace its method `{method}`; write `pub struct {}` there to let other files extend it",
                def.name, def.name
            ));
        }
        let originals: Vec<usize> = (0..funcs.len())
            .filter(|&j| j != i && funcs[j].name == f.name && files[j].as_deref() != Some(file.as_str()))
            .collect();
        for &j in &originals {
            if funcs[j].origin.is_const {
                return Err(format!(
                    "method `{}` is `const` in {}: {file} cannot replace it",
                    f.name,
                    files[j].as_deref().unwrap_or("its file")
                ));
            }
        }
        if let Some((other, _)) = winners.get(f.name.as_str())
            && *other != file
        {
            return Err(format!(
                "method `{}` of `{}` is replaced by both {other} and {file}: only one file may replace it",
                f.name, def.name
            ));
        }
        winners.insert(f.name.as_str(), (file, i));
        for j in originals {
            dropped[j] = true;
        }
    }
    let mut i = 0;
    funcs.retain(|_| {
        i += 1;
        !dropped[i - 1]
    });
    Ok(())
}

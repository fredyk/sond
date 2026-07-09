// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0031: the checks of struct inheritance (`struct C: A, B { .. }`).
//!
//! The parser stores each parent as an inline field named after its type, so by this pass a child is
//! an ordinary struct with such fields. What cannot be left to the lowering is whether the program
//! means anything: a parent that does not exist, a cycle, the same ancestor reached twice (two copies
//! of its fields), a field name used by two ancestors, and above all a method that two parents both
//! provide without the child saying which one it uses.

use crate::ast::*;
use std::collections::{HashMap, HashSet};

/// The parents of `s`: the first fields the parser stored for `struct C: A, B`.
fn parents_of(s: &StructDef) -> Vec<String> {
    s.fields.iter().take(s.origin.parents as usize).map(|f| f.name.clone()).collect()
}

struct Hierarchy<'a> {
    defs: HashMap<&'a str, &'a StructDef>,
    methods: HashMap<String, HashSet<String>>,
}

impl<'a> Hierarchy<'a> {
    /// Every ancestor of `name` with the struct it was reached through, failing on a cycle or a
    /// parent that is not declared.
    fn ancestors(&self, name: &str, via: &mut Vec<String>, out: &mut Vec<String>) -> Result<(), String> {
        let def = self.defs[name];
        via.push(name.to_string());
        for p in parents_of(def) {
            if !self.defs.contains_key(p.as_str()) {
                return Err(format!("struct `{name}` extends `{p}`, which is not declared: declare `struct {p} {{ .. }}`"));
            }
            if via.contains(&p) {
                return Err(format!("struct `{name}` extends `{p}`, which extends `{name}` again: inheritance cannot be circular"));
            }
            out.push(p.clone());
            self.ancestors(&p, via, out)?;
        }
        via.pop();
        Ok(())
    }

    /// The method names `name` has, each with the struct that defines the one it calls.
    fn provided(&self, name: &str) -> Result<HashMap<String, String>, String> {
        let def = self.defs[name];
        let mut found: HashMap<String, String> = HashMap::new();
        let mut from: HashMap<String, String> = HashMap::new();
        let own = self.methods.get(name).cloned().unwrap_or_default();
        for p in parents_of(def) {
            for (m, owner) in self.provided(&p)? {
                if own.contains(&m) {
                    continue;
                }
                if let Some(first) = found.get(&m)
                    && *first != owner
                {
                    return Err(format!(
                        "struct `{name}` inherits method `{m}` from both `{}` and `{p}`: define `{m}` in `{name}` to say which one it uses",
                        from[&m]
                    ));
                }
                found.insert(m.clone(), owner);
                from.insert(m, p.clone());
            }
        }
        for m in own {
            found.insert(m, name.to_string());
        }
        Ok(found)
    }
}

/// Refuses a program whose inheritance does not mean anything. Programs without inheritance pass at
/// once.
pub fn check(funcs: &[Function], structs: &[StructDef]) -> Result<(), String> {
    if !structs.iter().any(|s| !parents_of(s).is_empty()) {
        return Ok(());
    }
    let defs: HashMap<&str, &StructDef> = structs.iter().map(|s| (s.name.as_str(), s)).collect();
    let mut methods: HashMap<String, HashSet<String>> = HashMap::new();
    for s in structs {
        let prefix = format!("{}_", s.name);
        let set: HashSet<String> = funcs.iter().filter_map(|f| f.name.strip_prefix(&prefix)).map(str::to_string).collect();
        methods.insert(s.name.clone(), set);
    }
    let h = Hierarchy { defs, methods };
    for s in structs {
        if parents_of(s).is_empty() {
            continue;
        }
        let mut all = Vec::new();
        h.ancestors(&s.name, &mut Vec::new(), &mut all)?;
        let mut seen = HashSet::new();
        for a in &all {
            if !seen.insert(a.clone()) {
                return Err(format!(
                    "struct `{}` reaches `{a}` through two of its parents: it would hold two copies of its fields",
                    s.name
                ));
            }
        }
        let mut owners: HashMap<&str, &str> = HashMap::new();
        for who in std::iter::once(s.name.as_str()).chain(all.iter().map(String::as_str)) {
            let parents = parents_of(h.defs[who]);
            for f in &h.defs[who].fields {
                if parents.contains(&f.name) {
                    continue;
                }
                if let Some(prev) = owners.insert(f.name.as_str(), who) {
                    return Err(format!(
                        "struct `{}` has two fields named `{}`: one in `{prev}` and one in `{who}`",
                        s.name, f.name
                    ));
                }
            }
        }
        h.provided(&s.name)?;
    }
    Ok(())
}

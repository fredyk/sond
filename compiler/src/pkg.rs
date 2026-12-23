// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Prebuilt library objects (`pkg/<target>/<module>.o`).
//!
//! `sond pkg build LIB PKG` compiles every library module under `LIB` into a relocatable object of
//! its own, `PKG/<target>/<path of the module, without .snd>.o`, holding the code of that module's
//! functions and nothing else: no `main`, no runtime, no data of the module's globals (the program
//! that links the object defines those, once). Beside each object, `<module>.meta` says what the
//! object needs from the program; `libsond.a` groups every object; `MANIFEST` lists them, one line
//! each: `<key> <sha256 of the object> <sha256 of the meta> <path>.o`.
//!
//! A program that includes library modules takes each one's object instead of generating and
//! assembling its code again when the object is fresh: listed with the key the compiler computes
//! for the module's file now, and with the bytes listed. The key of a file is a Merkle hash: its
//! own bytes, its path under the library root, the keys of the files it includes, the target, the
//! active features and the compiler's identity. A change anywhere below a module makes its object
//! stale, and a stale or damaged object is never used: the module is compiled from source as it
//! always was. `SOND_NO_PKG=1` turns the lookup off.
//!
//! The names. Inside a program the splice renames a name two files define to `name__f<id>`, with
//! an id that depends on the order the program's include walk met the files, so the same function
//! has different names in different programs. An object needs one name, the same in every program:
//! every name a library file defines is spelled `name__p<tag>` in the assembly of both the object
//! and the program ([`canonical`]), where the tag is a hash of the file's path under its root.
//!
//! Where objects are looked for: a module at `<root>/<path>.snd` under a library root `<root>`
//! has them in [`pkg_dir`] of that root: `pkg/` beside a root named `lib` (the layout of the
//! release tarball and of a source tree), `sond-pkg` beside the installed `<prefix>/lib/sond`.

use crate::resolve::ProgramFile;
use crate::sha256::{hex, sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The version of the object scheme: part of every key, so a change of scheme makes every object
/// written under the old one stale.
const SCHEME: &str = "sond pkg 2";

/// The code targets an object can be built for, by the name its directory under `pkg/` takes.
pub const TARGETS: &[&str] = &["x86_64-linux"];

/// The environment variable that turns the lookup of prebuilt objects off: every module is then
/// compiled from source. `sond pkg build` sets it for every compile it runs.
pub const NO_PKG_ENV: &str = "SOND_NO_PKG";

/// The compiler's identity: its version and the hash of its sources, as `build.rs` computed it.
/// The same for every host the same sources are built for.
pub fn compiler_identity() -> String {
    format!("{} {}", env!("CARGO_PKG_VERSION"), env!("SONDC_SOURCE_HASH"))
}

/// The archive directory of a library root: `pkg` beside a root named `lib`, `<name>-pkg` beside
/// any other root (`<prefix>/lib/sond` -> `<prefix>/lib/sond-pkg`).
pub fn pkg_dir(root: &Path) -> PathBuf {
    let parent = root.parent().unwrap_or(Path::new("."));
    match root.file_name().and_then(|n| n.to_str()) {
        Some("lib") | None => parent.join("pkg"),
        Some(name) => parent.join(format!("{name}-pkg")),
    }
}

/// The library root a module lives under and its path from that root, without `.snd`: the
/// nearest ancestor named `lib`, or named `sond` inside a `lib`. `None` for a file under no
/// library root, which never has an object.
pub fn locate(module: &Path) -> Option<(PathBuf, String)> {
    // Absolute, but symlinks kept: an installed library root is often a link to a staged tree
    // (`lib/sond -> .sond.tree.XXXX`), and the root is the name, not what it points at.
    let module = std::path::absolute(module).ok()?;
    let stem = module.to_str()?.strip_suffix(".snd")?.to_string();
    let mut dir = module.parent();
    while let Some(d) = dir {
        let name = d.file_name().and_then(|n| n.to_str());
        let parent_name = d.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str());
        if name == Some("lib") || (name == Some("sond") && parent_name == Some("lib")) {
            let rel = Path::new(&stem).strip_prefix(d).ok()?.to_str()?.to_string();
            return Some((d.to_path_buf(), rel));
        }
        dir = d.parent();
    }
    None
}

/// The key of every file of a program, in the order of `files`: `None` only for a file that
/// cannot be read or sits in an include cycle, and for every file that includes one.
pub fn file_keys(files: &[ProgramFile], target: &str, features: &[String]) -> Vec<Option<String>> {
    let mut feats = features.to_vec();
    feats.sort();
    feats.dedup();
    let head = format!("{SCHEME}\0{}\0{target}\0{}", compiler_identity(), feats.join(","));
    let index: HashMap<&Path, usize> = files.iter().enumerate().map(|(i, f)| (f.canon.as_path(), i)).collect();
    // 0 = not visited, 1 = in progress (an include cycle: no key), 2 = done.
    let mut state = vec![0u8; files.len()];
    let mut keys: Vec<Option<String>> = vec![None; files.len()];
    fn visit(
        i: usize,
        files: &[ProgramFile],
        index: &HashMap<&Path, usize>,
        head: &str,
        state: &mut [u8],
        keys: &mut [Option<String>],
    ) -> Option<String> {
        match state[i] {
            1 => return None,
            2 => return keys[i].clone(),
            _ => {}
        }
        state[i] = 1;
        let key = compute(i, files, index, head, state, keys);
        state[i] = 2;
        keys[i] = key.clone();
        key
    }
    fn compute(
        i: usize,
        files: &[ProgramFile],
        index: &HashMap<&Path, usize>,
        head: &str,
        state: &mut [u8],
        keys: &mut [Option<String>],
    ) -> Option<String> {
        // A file under no library root is named by its file name: it still has a key (`sondc
        // --pkg-key` answers for any file), but no object is ever looked up for it.
        let rel = match locate(&files[i].path) {
            Some((_, rel)) => rel,
            None => files[i].path.file_stem()?.to_str()?.to_string(),
        };
        let bytes = std::fs::read(&files[i].canon).ok()?;
        let mut below = Vec::new();
        for inc in &files[i].includes {
            let j = *index.get(inc.as_path())?;
            below.push(visit(j, files, index, head, state, keys)?);
        }
        below.sort();
        let mut text = format!("{head}\0{rel}\0").into_bytes();
        text.extend_from_slice(&bytes);
        text.extend_from_slice(format!("\0{}", below.join(",")).as_bytes());
        Some(hex(&sha256(&text)))
    }
    for i in 0..files.len() {
        visit(i, files, &index, &head, &mut state, &mut keys);
    }
    keys
}

/// The spelling of `name`, defined by the library file at `rel` under its root, in the assembly of
/// every program and every object: the same whatever program includes the file.
pub fn canonical(name: &str, rel: &str) -> String {
    format!("{name}__p{}", &hex(&sha256(rel.as_bytes()))[..10])
}

/// How the splice spelled `name`, defined by `file`, in the program it resolved.
pub fn spliced(name: &str, file: &ProgramFile, colliding: &HashSet<String>) -> String {
    match file.id {
        Some(id) if colliding.contains(name) => format!("{name}__f{id}"),
        _ => name.to_string(),
    }
}

/// The names to respell for the files `which` of a program: the spliced spelling of every name
/// those files define that is a symbol of the program (`is_symbol`: a function or a global), to
/// its canonical one. A platform entry point (`main`, `_start`, `efi_main`) is never respelled.
pub fn respellings(
    files: &[ProgramFile],
    which: &[usize],
    colliding: &HashSet<String>,
    is_symbol: &dyn Fn(&str) -> bool,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for &i in which {
        let Some((_, rel)) = locate(&files[i].path) else { continue };
        for n in &files[i].names {
            if matches!(n.as_str(), "main" | "_start" | "efi_main") {
                continue;
            }
            let s = spliced(n, &files[i], colliding);
            if is_symbol(&s) {
                map.insert(s, canonical(n, &rel));
            }
        }
    }
    map
}

/// Rewrites every symbol of `asm` that `map` names: label definitions and operands, never a
/// mnemonic, a directive, a register, a local label, a relocation suffix, a comment or the
/// text of a string.
pub fn respell_asm(asm: &str, map: &HashMap<String, String>) -> String {
    if map.is_empty() {
        return asm.to_string();
    }
    let mut out = String::with_capacity(asm.len() + asm.len() / 8);
    for line in asm.split_inclusive('\n') {
        respell_line(line, map, &mut out);
    }
    out
}

fn respell_line(line: &str, map: &HashMap<String, String>, out: &mut String) {
    let b = line.as_bytes();
    let is_ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = 0;
    // The first word of a statement is its mnemonic (or a directive, or a label being defined).
    let mut first = true;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            // Copied whole, a character at a time; an escaped one is never the closing quote.
            let len = line[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&line[i..i + len]);
            if c == b'\\' && i + len < b.len() {
                let l2 = line[i + len..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&line[i + len..i + len + l2]);
                i += len + l2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += len;
            continue;
        }
        match c {
            b'"' => {
                in_str = true;
                out.push('"');
                i += 1;
            }
            b'#' => {
                out.push_str(&line[i..]);
                return;
            }
            b';' => {
                first = true;
                out.push(';');
                i += 1;
            }
            _ if is_ident(c) && !c.is_ascii_digit() => {
                let start = i;
                while i < b.len() && is_ident(b[i]) {
                    i += 1;
                }
                let word = &line[start..i];
                let prev = if start > 0 { b[start - 1] } else { b' ' };
                let defines_label = b.get(i) == Some(&b':');
                let skip = matches!(prev, b'%' | b'.' | b'@')
                    || (first && !defines_label);
                first = false;
                match map.get(word) {
                    Some(to) if !skip => out.push_str(to),
                    _ => out.push_str(word),
                }
            }
            _ if c.is_ascii_digit() => {
                // A number (or the tail of one, `0x1f`): never a symbol.
                while i < b.len() && is_ident(b[i]) {
                    out.push(b[i] as char);
                    i += 1;
                }
            }
            _ => {
                if !c.is_ascii_whitespace() {
                    first = false;
                }
                // A character of the line that is not ASCII is copied whole.
                let len = line[i..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&line[i..i + len]);
                i += len;
            }
        }
    }
}

/// What a module's object needs from the program that links it, and what it defines.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    /// The runtime helpers its code calls (`print_int`, `arena`, ...), which the program emits.
    pub runtime: Vec<String>,
    /// The symbols it leaves undefined: the program and the other objects define them.
    pub needs: Vec<String>,
    /// The symbols it defines for others: the canonical names of its module's functions.
    pub defines: Vec<String>,
}

impl Meta {
    pub fn render(&self) -> String {
        format!(
            "# {SCHEME} module\nruntime {}\nneeds {}\ndefines {}\n",
            self.runtime.join(" "),
            self.needs.join(" "),
            self.defines.join(" ")
        )
    }

    pub fn parse(text: &str) -> Option<Meta> {
        let mut m = Meta::default();
        let mut seen = 0;
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let (k, v) = line.split_once(' ').unwrap_or((line, ""));
            let words: Vec<String> = v.split_whitespace().map(str::to_string).collect();
            match k {
                "runtime" => m.runtime = words,
                "needs" => m.needs = words,
                "defines" => m.defines = words,
                _ => return None,
            }
            seen += 1;
        }
        (seen == 3).then_some(m)
    }
}

/// One line of a MANIFEST.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub key: String,
    pub sha256: String,
    pub meta_sha256: String,
    /// The object's path under `pkg/<target>/`, `.o` included.
    pub path: String,
}

/// The first line of every MANIFEST.
pub fn manifest_header(target: &str) -> String {
    format!("# {SCHEME} {target} sondc {}", compiler_identity())
}

/// Renders a MANIFEST: the header, then the entries sorted by path.
pub fn render_manifest(target: &str, entries: &[Entry]) -> String {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut out = manifest_header(target);
    out.push('\n');
    for e in &sorted {
        out.push_str(&format!("{} {} {} {}\n", e.key, e.sha256, e.meta_sha256, e.path));
    }
    out
}

/// Reads a MANIFEST. Comment lines are skipped; a line that is not four words is refused, so a
/// damaged manifest is never half-read.
pub fn parse_manifest(text: &str) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let w: Vec<&str> = line.split(' ').collect();
        if w.len() != 4 || w[..3].iter().any(|h| h.len() != 64) {
            return Err(format!(
                "MANIFEST line {}: `{line}` is not `<key> <sha256> <sha256 of the meta> <path>`",
                i + 1
            ));
        }
        out.push(Entry { key: w[0].into(), sha256: w[1].into(), meta_sha256: w[2].into(), path: w[3].into() });
    }
    Ok(out)
}

/// A library module's object, found fresh.
#[derive(Debug, Clone)]
pub struct Prebuilt {
    pub object: PathBuf,
    pub meta: Meta,
}

/// The prebuilt object of the file at `path` (a library module) for `target`, when its manifest
/// lists it with exactly `key` and the object and meta on disk are the bytes listed. `manifests`
/// caches each pkg directory's manifest across the files of one program.
pub fn prebuilt(
    path: &Path,
    target: &str,
    key: &str,
    manifests: &mut HashMap<PathBuf, Option<Vec<Entry>>>,
) -> Option<Prebuilt> {
    let (root, rel) = locate(path)?;
    let dir = pkg_dir(&root).join(target);
    let entries = manifests
        .entry(dir.clone())
        .or_insert_with(|| parse_manifest(&std::fs::read_to_string(dir.join("MANIFEST")).ok()?).ok())
        .as_ref()?;
    let want = format!("{rel}.o");
    let entry = entries.iter().find(|e| e.path == want)?;
    if entry.key != key {
        return None;
    }
    let object = dir.join(&want);
    if hex(&sha256(&std::fs::read(&object).ok()?)) != entry.sha256 {
        return None;
    }
    let meta_text = std::fs::read(dir.join(format!("{rel}.meta"))).ok()?;
    if hex(&sha256(&meta_text)) != entry.meta_sha256 {
        return None;
    }
    let meta = Meta::parse(std::str::from_utf8(&meta_text).ok()?)?;
    Some(Prebuilt { object, meta })
}

/// The name of a module's object inside `libsond.a`: its path with `/` written `__`, so two
/// modules of the same file name in different directories stay two members.
pub fn member_name(rel: &str) -> String {
    format!("{}.o", rel.replace('/', "__"))
}

/// The library modules under `lib`: every `.snd` that is not a test (`*test.snd`, anything under
/// a `tests`, `test`, `testdata` or `fixtures` directory), as paths from `lib` without `.snd`,
/// sorted. The same rule the release applies to the sources it ships.
pub fn library_modules(lib: &Path) -> Vec<String> {
    fn walk(dir: &Path, lib: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !matches!(name.as_str(), "tests" | "test" | "testdata" | "fixtures") {
                    walk(&p, lib, out);
                }
            } else if let Some(stem) = name.strip_suffix(".snd")
                && !stem.ends_with("test")
                && let Ok(rel) = p.strip_prefix(lib)
            {
                let rel = rel.to_string_lossy().replace('\\', "/");
                out.push(rel.strip_suffix(".snd").unwrap_or(&rel).to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(lib, lib, &mut out);
    out.sort();
    out
}

/// `f` over every item, on up to `jobs` threads, with the results in the items' order.
pub fn parallel_map<T: Sync, R: Send>(items: &[T], jobs: usize, f: impl Fn(usize, &T) -> R + Sync) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|scope| {
        for _ in 0..jobs.clamp(1, items.len().max(1)) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                let r = f(i, item);
                done.lock().unwrap_or_else(|p| p.into_inner()).push((i, r));
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(|p| p.into_inner());
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    #[test]
    fn parallel_map_keeps_the_order_of_the_items_whatever_the_jobs() {
        let items: Vec<u64> = (0..50).collect();
        for jobs in [0, 1, 3, 64] {
            let got = parallel_map(&items, jobs, |i, x| (i as u64) * 1000 + x * 2);
            let want: Vec<u64> = items.iter().map(|x| x * 1000 + x * 2).collect();
            assert_eq!(got, want, "jobs = {jobs}");
        }
        assert!(parallel_map(&[] as &[u8], 4, |_, _| 0).is_empty());
    }

    #[test]
    fn the_archive_directory_sits_beside_the_library_root() {
        assert_eq!(pkg_dir(Path::new("/x/sond-lib/lib")), PathBuf::from("/x/sond-lib/pkg"));
        assert_eq!(pkg_dir(Path::new("/opt/sond/lib/sond")), PathBuf::from("/opt/sond/lib/sond-pkg"));
    }

    #[test]
    fn a_module_is_located_under_its_nearest_library_root() {
        let d = Scratch::new("sond_pkg_locate");
        for f in ["t/lib/any/json.snd", "p/lib/sond/any/json.snd", "q/other/x.snd"] {
            std::fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            std::fs::write(d.join(f), "").unwrap();
        }
        let (root, rel) = locate(&d.join("t/lib/any/json.snd")).unwrap();
        assert_eq!((root.ends_with("t/lib"), rel.as_str()), (true, "any/json"));
        let (root, rel) = locate(&d.join("p/lib/sond/any/json.snd")).unwrap();
        assert_eq!((root.ends_with("lib/sond"), rel.as_str()), (true, "any/json"));
        assert_eq!(locate(&d.join("q/other/x.snd")), None);
    }

    #[test]
    fn a_manifest_reads_back_what_was_written_and_refuses_a_damaged_line() {
        let k = "a".repeat(64);
        let s = "b".repeat(64);
        let m = "c".repeat(64);
        let entries = vec![
            Entry { key: k.clone(), sha256: s.clone(), meta_sha256: m.clone(), path: "x86_64/linux/io.o".into() },
            Entry { key: k.clone(), sha256: s.clone(), meta_sha256: m.clone(), path: "any/json.o".into() },
        ];
        let text = render_manifest("x86_64-linux", &entries);
        let back = parse_manifest(&text).unwrap();
        assert_eq!(back[0].path, "any/json.o", "sorted by path");
        assert_eq!(back.len(), 2);
        assert!(parse_manifest(&format!("{k} {s} any/json.o\n")).is_err());
    }

    #[test]
    fn a_meta_reads_back_what_was_written() {
        let m = Meta {
            runtime: vec!["print_int".into(), "arena".into()],
            needs: vec!["calls__p0123456789".into(), "sond_arena_tcb".into()],
            defines: vec![],
        };
        assert_eq!(Meta::parse(&m.render()), Some(m));
        assert_eq!(Meta::parse("runtime\nneeds\n"), None, "a meta cut short is refused");
    }

    #[test]
    fn the_canonical_name_depends_on_the_name_and_the_file_only() {
        assert_eq!(canonical("scale", "any/m1"), canonical("scale", "any/m1"));
        assert_ne!(canonical("scale", "any/m1"), canonical("scale", "any/m2"));
        assert!(canonical("scale", "any/m1").starts_with("scale__p"));
    }

    #[test]
    fn respelling_touches_symbols_and_nothing_else() {
        let map: HashMap<String, String> = [
            ("scale__f2", "scale__pX"),
            ("add", "add__pY"),
            ("calls", "calls__pZ"),
            ("movq", "WRONG"),
            ("rax", "WRONG"),
            ("PLT", "WRONG"),
            ("quad", "WRONG"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let asm = ".text\n.globl add\nadd:\n    movq calls(%rip), %rax\n    call scale__f2\n    \
                   leaq add(%rip), %rax\n    movq $calls, %rax\n    call add@PLT\n    \
                   .quad add\n    .ascii \"add calls\"\n    # add here\n.Ladd3:\n    jmp .Ladd3\n";
        let want = ".text\n.globl add__pY\nadd__pY:\n    movq calls__pZ(%rip), %rax\n    call scale__pX\n    \
                    leaq add__pY(%rip), %rax\n    movq $calls__pZ, %rax\n    call add__pY@PLT\n    \
                    .quad add__pY\n    .ascii \"add calls\"\n    # add here\n.Ladd3:\n    jmp .Ladd3\n";
        assert_eq!(respell_asm(asm, &map), want);
    }

    #[test]
    fn a_file_key_changes_with_what_it_includes_and_not_with_where_the_tree_is() {
        let d = Scratch::new("sond_pkg_keys");
        let mk = |root: &str, m1: &str| -> Vec<ProgramFile> {
            let lib = d.join(root).join("lib/any");
            std::fs::create_dir_all(&lib).unwrap();
            std::fs::write(lib.join("m1.snd"), m1).unwrap();
            std::fs::write(lib.join("m2.snd"), "include \"any/m1.snd\"\n").unwrap();
            let f = |n: &str, inc: Vec<PathBuf>| ProgramFile {
                path: lib.join(n),
                canon: lib.join(n),
                id: None,
                names: HashSet::new(),
                includes: inc,
            };
            vec![f("m2.snd", vec![lib.join("m1.snd")]), f("m1.snd", vec![])]
        };
        let a = file_keys(&mk("a", "pub fn x() {}\n"), "x86_64-linux", &[]);
        let b = file_keys(&mk("b", "pub fn x() {}\n"), "x86_64-linux", &[]);
        let c = file_keys(&mk("c", "pub fn y() {}\n"), "x86_64-linux", &[]);
        assert!(a.iter().all(Option::is_some));
        assert_eq!(a, b, "moving the tree keeps every key");
        assert_ne!(a[1], c[1]);
        assert_ne!(a[0], c[0], "a change in an included file changes the includer's key");
        assert_ne!(a, file_keys(&mk("a", "pub fn x() {}\n"), "x86_64-linux", &["f".into()]));
    }

    #[test]
    fn library_modules_leave_out_tests() {
        let d = Scratch::new("sond_pkg_modules");
        for f in ["any/a.snd", "any/a_test.snd", "any/x_blocktest.snd", "any/tests/t.snd", "x86_64/linux/io.snd", "any/README.md"] {
            std::fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            std::fs::write(d.join(f), "").unwrap();
        }
        assert_eq!(library_modules(d.path()), vec!["any/a".to_string(), "x86_64/linux/io".to_string()]);
    }
}

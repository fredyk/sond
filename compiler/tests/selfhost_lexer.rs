// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0020 step 1: the Sond lexer (`lib/compiler/lexer.snd`) tokenizes exactly like the Rust
//! one. `lib/compiler/tokdump.snd` is compiled with the `sondc` this run built, fed every `.snd`
//! file of the corpus on stdin, and its token dump (RFC-0020 §6.1) is compared byte for byte with
//! the dump of `sondc::lexer::tokenize_located` on the same text.

#[path = "selfhost/dump.rs"]
mod dump;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("compiler/ sits in the repository")
        .to_path_buf()
}

/// Every `.snd` file under lib/, examples/ and tests/, in a stable order.
fn corpus() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "snd") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for d in ["lib", "examples", "tests"] {
        walk(&repo_root().join(d), &mut out);
    }
    out.sort();
    out
}

/// The token dumper, built once per test process: two tests building it into the same path at
/// the same time would run a file still open for writing (ETXTBSY).
fn tokdump() -> &'static Path {
    static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(|| build_sond("tokdump.snd"))
}

/// This process's build directory. A static is never dropped, so the directory outlives every
/// test that runs the binary in it; the next run's `scratch::sweep` removes it once this pid is
/// gone.
fn build_dir() -> &'static Path {
    static DIR: std::sync::OnceLock<sondc::scratch::Scratch> = std::sync::OnceLock::new();
    DIR.get_or_init(|| sondc::scratch::Scratch::new("selfhost"))
}

/// Builds a Sond program of lib/compiler with this run's `sondc`, into a per-process path.
fn build_sond(program: &str) -> PathBuf {
    let src = repo_root().join("lib/compiler").join(program);
    let dir = build_dir();
    let out = dir.join(program.trim_end_matches(".snd"));
    let res = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&src)
        .arg("-o")
        .arg(&out)
        // An empty HOME: the build cache must not answer for a program this run has to build.
        .env("HOME", dir)
        .output()
        .expect("sondc must run");
    assert!(
        res.status.success(),
        "{program} must compile:\n{}{}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );
    out
}

/// Runs `bin` with `input` on stdin and returns what it printed.
fn run(bin: &Path, input: &[u8]) -> String {
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the dumper must start");
    let mut stdin = child.stdin.take().unwrap();
    let data = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let out = child.wait_with_output().expect("the dumper must finish");
    writer.join().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The first line where two dumps part, for a readable failure.
fn first_difference(rust: &str, sond: &str) -> String {
    for (i, (r, s)) in rust.lines().zip(sond.lines()).enumerate() {
        if r != s {
            return format!("line {}: rust `{r}` / sond `{s}`", i + 1);
        }
    }
    format!(
        "one dump is a prefix of the other ({} vs {} lines)",
        rust.lines().count(),
        sond.lines().count()
    )
}

#[test]
fn the_token_dump_format_is_the_one_the_rfc_specifies() {
    let src = "let x = \"a\\n\u{e9}\"\nif !x { y[0] ~~ 1.50 } # test \"t\" test\n";
    let want = "\
1:1 Let
1:5 Ident x
1:7 Eq
1:9 Str \"a\\x0a\\xc3\\xa9\"
1:15 Semicolon
2:1 If
2:4 Not
2:5 Ident x
2:7 LBrace
2:9 Ident y
2:10 LBracket
2:11 Int 0
2:12 RBracket
2:14 TildeTilde
2:17 Decimal 1.50
2:22 RBrace
2:24 Hash
2:26 Test
2:31 Str \"t\"
2:35 Ident test
end 20
";
    assert_eq!(dump::token_dump(src), want);
    assert_eq!(dump::token_dump("let a = 1 $ 2"), "error 1:11\n");
    assert_eq!(dump::token_dump("let a = 0x"), "error panic\n");
}

/// Hand-picked inputs at the lexer's edges, each compared Rust against Sond.
#[test]
fn the_sond_lexer_agrees_on_the_edge_cases() {
    let bin = tokdump();
    let cases: &[&str] = &[
        "",
        "\n\n",
        "fn main() -> i64 { 0 }\n",
        "let tâche = donnée + ñ\n",
        "x // comment\ny\n",
        "a\r\nb\r\n",
        "'A' '\\n' '\\0' '\\\\' '\\'' 'é' '\\q'\n",
        "\"esc \\t \\r \\0 \\\\ \\\" \\q \\é\"\n",
        "\"unterminated",
        "\"trailing backslash \\",
        "0xFFFFFFFFFFFFFFFF 0x3f 0Xab 12 9223372036854775807\n",
        "1.5 1. 1.x 42.foo\n",
        "a >>> b >> c >= d > e << f <= g < h\n",
        "a == b = c => d != e ! f\n",
        "a && b & c || d | e ^ f ~ g ~~ h\n",
        "a..b.c -> d :e ,f ;g\n",
        "spawn par graph iface use enum match as impl pub priv\n",
        "requires where ensures invariant effects interrupt wrapping struct\n",
        "return\nbreak\ncontinue\ntrue\nfalse\n]\n)\n}\n",
        "test \"name\" { }\nfn test() { test }\ntest\n",
        "and or implies in while for if else let fn\n",
        "#[feature(x)]\n",
        "let a = 1 ? 2",
        "let a = 1 $ 2",
        "a ++ b + +c ++\nd?\ne\n",
        "x /* c */ y\n",
        "x /* a\nb */ y\n",
        "a/**/b /*/ x */ c /* ** */\n",
        "x\n/* never",
        "\"\"\"raw \"q\" \\n\nline\"\"\" z\n",
        "\"\"\"open\n",
        "\"\" \"\"\"\"\"\"\n",
        "let a = 0x",
        "99999999999999999999",
        "x\u{a0}y",
        "→",
    ];
    let mut bad = Vec::new();
    for src in cases {
        let rust = dump::token_dump(src);
        let sond = run(bin, src.as_bytes());
        if rust != sond {
            bad.push(format!("{src:?}: {}", first_difference(&rust, &sond)));
        }
    }
    assert!(bad.is_empty(), "{} edge cases differ:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn the_sond_lexer_tokenizes_the_whole_corpus_like_the_rust_lexer() {
    let bin = tokdump();
    let files = corpus();
    assert!(files.len() > 100, "the corpus must be found ({} files)", files.len());
    let mut bad = Vec::new();
    let mut compared = 0;
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else {
            continue; // not UTF-8: sondc refuses it before the lexer
        };
        compared += 1;
        let rust = dump::token_dump(&src);
        let sond = run(bin, src.as_bytes());
        if rust != sond {
            bad.push(format!(
                "{}: {}",
                f.strip_prefix(repo_root()).unwrap().display(),
                first_difference(&rust, &sond)
            ));
        }
    }
    println!("token dump: {compared} files compared, {} differ", bad.len());
    assert!(
        bad.is_empty(),
        "{} of {compared} files tokenize differently:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

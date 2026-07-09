// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `sondc` command-line driver.
//!
//! Usage: `sondc <input.snd> [-o <output>] [--freestanding]`
//!
//! Compiles a single-function Sond source file to a native Linux/amd64
//! executable. By default it is hosted (linked with `cc`) and the function's
//! value becomes the process exit code. With `--freestanding` it links a static,
//! libc-free binary with its own `_start`: the shape of an initramfs `/init`
//! (the `kernel` profile). This is the tangible x86-64 compiler; it grows
//! alongside the backend.

use sondc::codegen::{
    ObfOptions, emit_freestanding_obf_g, emit_program_coverage_g, emit_program_debug_g,
    emit_program_jobs_g, emit_shared_aarch64_g, emit_shared_obf_g, emit_uefi_g, emit_windows_g,
};
use sondc::lexer::tokenize_located;
use sondc::parser::Parser;
use sondc::verify::verify_with_globals;
use std::path::Path;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 2 && args[1] == "--version" {
        println!("sondc {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.len() < 2 {
        eprintln!(
            "usage: sondc <input.snd> [-o <output>] [--freestanding | --uefi | --windows | --shared | --object] | sondc --version"
        );
        return ExitCode::from(2);
    }

    // The input is the first positional argument, skip flags (`--test`, `-o`, ...) and
    // the value that follows `-o`, so the source file may appear in any order.
    let mut input: Option<&String> = None;
    let mut skip_next = false;
    for a in &args[1..] {
        if skip_next {
            skip_next = false;
            continue;
        }
        if a == "-o" || a == "-j" || a == "--jobs" || a == "--target" {
            skip_next = true;
            continue;
        }
        if a.starts_with('-') {
            continue;
        }
        input = Some(a);
        break;
    }
    let Some(input) = input else {
        eprintln!(
            "usage: sondc <input.snd> [-o <output>] [--test | --freestanding | --uefi | --windows | --shared | --object]"
        );
        return ExitCode::from(2);
    };
    let output = parse_output_flag(&args).unwrap_or_else(|| default_output(input));
    let jobs = match jobs_from_args(&args) {
        Ok(j) => j,
        Err(msg) => {
            eprintln!("sondc: {msg}");
            return ExitCode::from(2);
        }
    };
    let freestanding = args.iter().any(|a| a == "--freestanding");
    let uefi = args.iter().any(|a| a == "--uefi");
    let windows = args.iter().any(|a| a == "--windows");
    let shared = args.iter().any(|a| a == "--shared");
    // A RELOCATABLE OBJECT with the same C ABI as `--shared`, for hosts that cannot load a shared
    // object at all: a Go binary for a distroless/static image has no dynamic loader, so the only
    // way to call Sond from it is to link the code in at build time. Same emitted code, stopped
    // one step earlier.
    let object = args.iter().any(|a| a == "--object");
    // The PIC16 target (16F684): emit MPASM/gpasm assembly and assemble it into a flashable
    // Intel HEX, the smallest target profile, an 8-bit microcontroller.
    let pic16 = args.iter().any(|a| a == "--pic16");
    // `--target <arch>`: the code-generation target. Default x86-64 (the host). `aarch64` emits
    // ARM64 for the C-ABI library path (`--shared`/`--object`), so a Sond core can be linked into
    // an Android/arm64 app. The host has no ARM assembler, so the `.s` is written for a cross/NDK
    // `cc` unless one is named in `SONDC_AARCH64_CC`.
    // `--target android` is `aarch64` plus the bionic runtime: Android's kernel is Linux, so the
    // aarch64 syscall numbers apply, but there is no `/etc/resolv.conf`, so DNS falls back to a
    // default resolver. Both facts reach the stdlib as compiler-seeded constants below.
    // `--target` takes a value; a missing or unknown one is an error, not a silent x86-64 build.
    let target = match args.iter().position(|a| a == "--target") {
        None => None,
        Some(i) => match args.get(i + 1).map(String::as_str) {
            Some(t @ ("aarch64" | "android")) => Some(t),
            other => {
                eprintln!(
                    "sondc: unknown --target `{}`, the ones available are `aarch64` and `android`",
                    other.unwrap_or("")
                );
                return ExitCode::from(2);
            }
        },
    };
    let target_android = target == Some("android");
    let target_aarch64 = target_android || target == Some("aarch64");
    let emit_header = args.iter().any(|a| a == "--emit-header");
    let debug = args.iter().any(|a| a == "--debug");

    // --- Binary obfuscation (anti-piracy; OFF by default, the default build is byte-identical) ---
    // `--strip` drops the internal/debug symbol table (`.symtab`/`.strtab`) from the artefact. On a
    // shared object the exported `pub fn` live in the DYNAMIC symbol table (`.dynsym`), which
    // `--strip-all` keeps, so the C ABI is untouched: only internal/local names disappear. For a
    // relocatable `--object`, `--strip-all` would also take the globals a linker needs, so there it
    // drops only the unneeded (local + debug) symbols and keeps the exported ones.
    // `--obfuscate[=level]` is the umbrella switch (default level 1). Level 1 turns on the cheap,
    // always-safe transforms (strip + encrypt-strings + rename-internal); level 2 adds control-flow
    // flattening. Individual `--strip` / `--encrypt-strings` / `--flatten` / `--rename-internal`
    // flags compose on top, so a build can ask for exactly one.
    let obf_level: Option<u32> = args.iter().find_map(|a| {
        if a == "--obfuscate" {
            Some(1)
        } else {
            a.strip_prefix("--obfuscate=").and_then(|v| v.parse().ok())
        }
    });
    let strip = args.iter().any(|a| a == "--strip") || obf_level.is_some();
    let encrypt_strings = args.iter().any(|a| a == "--encrypt-strings") || obf_level.is_some();
    let flatten = args.iter().any(|a| a == "--flatten") || obf_level.is_some_and(|l| l >= 2);
    let rename_internal =
        args.iter().any(|a| a == "--rename-internal") || obf_level.is_some();
    if target_aarch64
        && ((!shared && !object)
            || freestanding
            || uefi
            || windows
            || pic16
            || debug
            || strip
            || encrypt_strings
            || flatten
            || rename_internal)
    {
        eprintln!(
            "sondc: --target aarch64 builds a C-ABI library: it takes --shared or --object and no other form"
        );
        return ExitCode::from(2);
    }
    // The linker flag that strips a FINAL link (executable / shared object / freestanding): the
    // dynamic table (and thus every exported `pub fn`) is preserved.
    let strip_link_args: &[&str] = if strip { &["-Wl,--strip-all"] } else { &[] };
    // Any obfuscation at all. The build cache is keyed on the source + target only, so an
    // obfuscated build must never share an entry with the plain one (and a per-build cipher key
    // makes its output non-reproducible anyway); obfuscated builds skip the cache entirely.
    let obfuscated = strip || encrypt_strings || flatten || rename_internal;
    // The codegen-level obfuscation knobs, with a per-build rotating-XOR key for the strings. A
    // nonzero key so byte 0 is never left in the clear.
    let obf = ObfOptions {
        encrypt_strings,
        flatten,
        rename_internal,
        key: obf_key(),
    };
    // --- feature flags (conditional compilation) ------------------------------------------------
    // Isolated, add-only: every `--feature=NAME` (repeatable) turned on for this build. Kept apart
    // from the positional/`-o` parsing above. The `=NAME` form is why it does not disturb that loop,
    // which treats anything starting with `-` as a flag to skip. The names gate top-level items in
    // the parser and `include`/`import` lines in the resolver; a name no `feature NAME;` declares is
    // rejected once the declared set is known, just below.
    let active_features = sondc::feature_flags_from_args(&args);
    let active_feature_set: std::collections::HashSet<String> =
        active_features.iter().cloned().collect();
    // --- end feature flags ----------------------------------------------------------------------

    // Resolve `include "lib.snd"` directives (source-level, deduped) so multi-file
    // programs (a reusable library and the code that uses it) compile as one. `cov_scope`
    // is the set of functions coverage should measure (the entry's own code, not its
    // already-tested transitive dependencies).
    // Replace the default panic hook HERE, before anything that can panic. A panic in the compiler
    // is a bug in the compiler, and it must say so: the message and the place in the compiler's
    // source, not a silent exit 101 that looks like a refusal of the program. The default hook's
    // backtrace is dropped; the message names the spot that matters.
    std::panic::set_hook(Box::new(|info| {
        // The lexer and the parser refuse a program by panicking with a positioned payload that
        // `main` catches and prints as the refusal: those are not crashes, so they stay silent.
        if info.payload().is::<sondc::parser::ParsePanic>() || info.payload().is::<sondc::lexer::LexPanic>() {
            return;
        }
        // A back end that has no code for a construct refuses the program the same way; the
        // codegen catch prints that refusal, naming the source function.
        if info.payload().is::<sondc::codegen::Unsupported>() {
            return;
        }
        // A codegen worker's panic is caught on its thread and raised again on the calling one,
        // which prints the report: printing it here too would print one per worker.
        if std::thread::current().name() == Some(sondc::codegen::WORKER_THREAD_NAME) {
            return;
        }
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unsupported construct".to_string());
        let at = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "an unknown place".to_string());
        eprintln!("{}", crash_report(&msg, &at));
    }));
    let mut mark = sondc::timing_clock();
    let input_for_resolve = input.clone();
    let active_for_resolve = active_feature_set.clone();
    let resolved = match std::panic::catch_unwind(move || {
        sondc::resolve::resolve_includes_scoped_located_with_features(
            std::path::Path::new(&input_for_resolve),
            &active_for_resolve,
        )
    })
    .unwrap_or_else(|e| {
        Err(std::io::Error::other(format!(
            "cannot resolve the includes of {input}: {}",
            panic_message(&e)
        )))
    }) {
        Ok(r) => r,
        Err(e) => {
            // `e` already names the file that failed (the entry, or the nested include that
            // could not be resolved), so it is not re-blamed on `input` here.
            eprintln!("sondc: {e}");
            return ExitCode::FAILURE;
        }
    };
    mark("resolve");
    // Reject a `--feature=NAME` that no `feature NAME;` in the tree declares: the command-line twin
    // of a gate on an undeclared feature. Checked here, where the declared set is finally known.
    if let Err(e) = sondc::validate_active_features(&active_features, &resolved.declared_features) {
        eprintln!("sondc: {e}");
        return ExitCode::FAILURE;
    }
    let declared_features = resolved.declared_features.clone();
    let cov_files = resolved.cov_files.clone();
    let mut src = resolved.src;
    // RFC-0018: `--replicas` checks the replicated-mode rules on the user's source (the runtime's
    // own syscalls come later, so they are not seen), strips `unreplicated`, and appends the runtime.
    let replicas_list = sondc::replicated::replicas_from_args(&args);
    if let Some(list) = &replicas_list {
        if let Err(e) = sondc::replicated::parse_replica_list(list) {
            eprintln!("sondc: {e}");
            return ExitCode::FAILURE;
        }
        if let Err(e) = sondc::replicated::check_replicated_with_trusted(&src, sondc::replicated::TRUSTED_RUNTIME) {
            eprintln!("sondc: {e}");
            return ExitCode::FAILURE;
        }
        src = sondc::replicated::strip_unreplicated(&src).0;
    }
    let cov_scope = resolved.cov_scope;
    let cov_delegated = resolved.cov_delegated;
    let own_funcs = resolved.own_funcs;
    let spans = resolved.spans;
    // RFC-0016: in a --debug build, append the debug agent, WRITTEN IN SOND (see `debug_agent`). The
    // per-statement checkpoint (emitted by codegen) calls `__dbg_step(line)`; the agent is the Sond
    // that serves the socket step protocol. Appended after include resolution, so it depends only on
    // builtins (syscall / poke / peek).
    // RFC-0025: the lines of files declared `unsafe`, as the resolver saw them. What the compiler
    // appends itself (the debug agent, the replicated runtime) is its own low-level code and is
    // unsafe by construction: it talks to the machine through syscall / peek / poke.
    let mut unsafe_lines = spans.unsafe_lines();
    unsafe_lines.resize(src.lines().count(), false);
    // RFC-0026 (E2505): `peekN` / `pokeN` are gone from what a person writes; `*p` replaces them.
    // Only the text a person wrote is scanned, never what the compiler appends below.
    let forbidden = sondc::deref::forbidden_memory_calls(&src);
    if !forbidden.is_empty() {
        for (line, name) in &forbidden {
            let at = match spans.locate_line(*line) {
                Some(loc) => format!("{}:{}", loc.file.display(), loc.line),
                None => format!("{input}:{line}"),
            };
            let (op, form) = if name.starts_with("peek") {
                ("reads", "`*p`")
            } else {
                ("writes", "`*p = v`")
            };
            eprintln!(
                "sondc: {at}: `{name}` no longer exists; it {op} memory at an address and the pointer form is {form}, where `p` is a typed pointer such as `*u8` or `*i64` [E2505]"
            );
        }
        std::process::exit(1);
    }
    if debug {
        src.push_str(sondc::debug_agent::SOURCE);
    }
    if let Some(list) = &replicas_list {
        src.push_str(&sondc::replicated::runtime_for(list));
    }
    // RFC-0001 section 4.16: a run-time `++` is joined by a helper written in Sond, generic over
    // the element type, so only the element types a program joins get a copy. The heap one calls
    // `heap_alloc_ret_addr`, so it is added only to a program that has the heap.
    if src.contains("++") {
        src.push_str(sondc::generics::CONCAT_FILL_SOURCE);
        src.push_str(sondc::generics::CONCAT_ARENA_SOURCE);
        if src.contains("fn heap_alloc_ret_addr") {
            src.push_str(sondc::generics::CONCAT_HEAP_SOURCE);
        }
    }
    // What the compiler appended starts on the next line: unsafe as a whole, without blocks.
    let compiler_text_from = if src.lines().count() > unsafe_lines.len() { unsafe_lines.len() as u32 + 1 } else { 0 };
    unsafe_lines.resize(src.lines().count(), true);

    // Seed the target as two constant globals so the stdlib can select per-target at compile time
    // (the const-fold pre-pass resolves them regardless of source order): `__target_aarch64__`
    // picks the aarch64 syscall numbers in syscall-nums.snd, and `__target_android__` switches the
    // bionic paths (DNS fallback, openat/ppoll). Appended after the spans are captured, so error
    // positions in the user's own source are unaffected. Present (as 0) in every build, which also
    // makes the compilation cache distinguish an aarch64/android build from the host one.
    src.push_str(&format!(
        "\nlet __target_aarch64__ = {}\nlet __target_android__ = {}\n",
        target_aarch64 as i32, target_android as i32
    ));

    // Compilation cache: keyed on the resolved source, the target, and a
    // fingerprint of the compiler itself. On a hit, copy the cached binary and
    // skip the whole pipeline (parse/verify/codegen/link).
    let target_tag = if uefi {
        "uefi"
    } else if windows {
        "windows"
    } else if freestanding {
        "freestanding"
    } else if object {
        "object"
    } else if shared {
        "shared"
    } else if debug {
        // A --debug build has extra instrumentation, so it must not share a cache entry with the
        // normal build of the same source (they are different binaries).
        "host-debug"
    } else {
        "host"
    };
    // Test builds (`--test`, with or without `--coverage`/`--min-coverage`) are ephemeral
    // (synthesized per invocation and run once), and their output depends on flags not in the
    // cache key (the source alone). Never cache them, so a changed threshold or mode always
    // rebuilds.
    let is_test_build = args.iter().any(|a| a == "--test");
    // The PIC16 path uses gpasm and produces a HEX, not an ELF/PE, keep it out of the x86
    // binary cache (whose hit message and copied artefact assume a native binary).
    //
    // A QUERY is a question about the file, and a question must not produce an artefact. The
    // cache hit below copies a binary out under `output` (which, with no `-o`, is the source's
    // basename in the CALLER's working directory) and returns before the query is ever read.
    // `sond test <dir>` asks this of every file it sweeps, so a run from inside a checkout was
    // dropping an ELF next to the sources for each one whose cache was warm.
    //
    // Which flags those are is `sondc::QUERIES`, not a name written here: this was fixed once
    // for `--entry-info` alone, and `--emit-header` (whose stdout `tools/install.sh` redirects
    // straight into the header it PUBLISHES) kept returning the cache line as the header.
    let only_query = args.iter().any(|a| sondc::QUERIES.contains(&a.as_str()));
    // RFC-0006: the `deps.snd` that governs this entry decides what its pinned modules may do, so
    // the ledger joins the cache key.
    let pins = match sondc::grants::Pins::for_entry(Path::new(input)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("sondc: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cache_path = if is_test_build || pic16 || only_query || obfuscated || target_aarch64 {
        None
    } else {
        // The `unsafe` declarations are not in the spliced text (the resolver carries them per
        // line), so they join the key: a file that drops its declaration must be checked again,
        // not served the binary it had while it was unsafe.
        let unsafe_key: String = unsafe_lines.iter().map(|&u| if u { '1' } else { '0' }).collect();
        let pins_key = pins.as_ref().map(|p| format!("\0{}", p.key())).unwrap_or_default();
        build_cache_path(&format!("{src}\0{unsafe_key}{pins_key}"), target_tag, &active_features)
    };
    if let Some(cp) = &cache_path
        && cp.exists()
        && std::fs::copy(cp, &output).is_ok()
    {
        println!("sondc: wrote native x86-64 binary `{output}` (cached)");
        return ExitCode::SUCCESS;
    }

    // The parser and backend still `panic!`/`todo!` on constructs they do not
    // support yet. Catch that so the user (and any tool or model that
    // compiles generated code) get a clean one-line error instead of a Rust
    // backtrace, a good oracle explains the rejection. (The hook is already
    // silenced above, before include resolution, which can panic too.)
    let src_for_parse = src.clone();
    let features_for_parse = active_feature_set.clone();
    let declared_for_parse = declared_features.clone();
    let (
        mut funcs,
        mut globals,
        mut structs,
        externs,
        enums,
        ports,
        providers,
        uses,
        watchers,
        linear_kinds,
    ) =
        match std::panic::catch_unwind(move || {
            let (toks, lines, cols) = tokenize_located(&src_for_parse);
            // Keep the token stream: it is the only count of `test` blocks the parser cannot
            // influence, and comparing the two is what catches a parse that quietly dropped some.
            let declared_tests = toks.clone();
            let mut p = Parser::with_positions(toks, lines, cols);
            // Gate top-level items: an item marked `#[feature(NAME)]` survives only when NAME is
            // active (negated: only when it is not). The declared set lets the parser reject a gate
            // on a feature nothing declares.
            p.set_features(features_for_parse, declared_for_parse);
            p.set_unsafe_lines(unsafe_lines);
            p.set_compiler_text_from(compiler_text_from);
            let funcs = p.parse_program();
            let globals = p.take_globals();
            let structs = p.take_structs();
            let externs = p.take_externs();
            let enums = p.take_enums();
            let ports = p.take_ports();
            let providers = p.take_providers();
            let uses = p.take_uses();
            let watchers = p.take_watchers();
            let linear_kinds = p.take_linear_kinds();
            sondc::testing::check_all_tests_registered(&declared_tests, &funcs)
                .unwrap_or_else(|e| panic!("{e}"));
            (
                funcs, globals, structs, externs, enums, ports, providers, uses, watchers,
                linear_kinds,
            )
        }) {
            Ok(fg) => fg,
            Err(e) => {
                // The parser and lexer refuse with a POSITION: a line of the spliced text means
                // nothing to the author of the file it came from, so translate it back before
                // printing (and name the file it turns out to be, which may not be `input`).
                if let Some(pp) = e.downcast_ref::<sondc::parser::ParsePanic>() {
                    report_positioned(&spans, input, pp.line, pp.col, &pp.message);
                } else if let Some(lp) = e.downcast_ref::<sondc::lexer::LexPanic>() {
                    report_positioned(
                        &spans,
                        input,
                        lp.line,
                        lp.col,
                        &lp.message(),
                    );
                } else {
                    eprintln!("sondc: parse error in {input}: {}", panic_message(&e));
                }
                return ExitCode::FAILURE;
            }
        };

    mark("parse");
    // RFC-0022 part B: every later pass, the debug symbol table included, sees a transaction as the
    // loop and driver calls it becomes.
    if let Err(msg) = sondc::transaction::lower(&mut funcs, &enums) {
        let (msg, named) = spans.fix_message_lines(&msg);
        if named {
            eprintln!("sondc: {msg}");
        } else {
            eprintln!("sondc: {input}: {msg}");
        }
        return ExitCode::FAILURE;
    }
    // RFC-0016 §3.3: in a --debug build, fold the line-to-locals symbol table into the program as
    // data globals the agent reads, so it can name the debuggee's locals. Added before the checks and
    // the prover so the agent's references to these globals resolve like any other.
    if debug {
        globals.extend(sondc::debug_symtab::build_symtab_globals(&funcs));
    }

    // RFC-0014: bind each `use Port` to the one provider for the active target. A missing,
    // ambiguous, or signature-incomplete provider is a compile error here, before lowering.
    // The selected providers' methods are spliced into the function list, so the rest of the
    // pipeline (typeck, codegen) sees them as ordinary functions.
    let port_target = if pic16 { "pic16" } else { target_tag };
    match sondc::ports::resolve_ports(&ports, &providers, &uses, port_target) {
        Ok(spliced) => funcs.extend(spliced),
        Err(msg) => {
            eprintln!("sondc: {msg}");
            return ExitCode::FAILURE;
        }
    }

    if let Some(topic) = args.iter().find_map(|a| a.strip_prefix("--explain=")) {
        match topic {
            "decimal" => print!("{}", sondc::explain::decimal(&funcs)),
            "frontier" => print!("{}", sondc::explain::frontier(&funcs, &externs)),
            other => {
                eprintln!("sondc: --explain knows `decimal` and `frontier`, not `{other}`");
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }

    // `--entry-info`: what a tool needs to reason about a whole tree, from the compiler that
    // decides it rather than from a second copy of the rule that drifts. Two facts:
    //   tests: N        how many `test` blocks the parser saw (0 = this file is not an entry)
    //   covers: <path>  one line per file this entry answers for in its coverage denominator
    //   measurable: N   how many functions of ITS OWN a gate could measure
    // A module that appears in no entry's `covers:` is a module no gate ever reads, unless
    // `measurable` is 0, in which case there is no gate to give it: a file of pure constants,
    // or the test harness itself, whose every function the coverage build skips by name.
    if args.iter().any(|a| a == "--entry-info") {
        println!("tests: {}", funcs.iter().filter(|f| f.is_test).count());
        for f in &cov_files {
            println!("covers: {}", f.display());
        }
        let measurable = own_funcs
            .iter()
            .filter(|n| !sondc::codegen::never_instrumented(n))
            .count();
        println!("measurable: {measurable}");
        return ExitCode::SUCCESS;
    }

    // `test "..." { .. }` blocks are inert in an ordinary compile, only `sond test`
    // gathers and runs them. In `--test` mode, keep the tests, drop the file's own
    // `main`, and synthesize a harness `main` that runs each test; otherwise drop the
    // tests so a source file may carry them without pulling test-only calls (assert, ...)
    // into the shipped program.
    let test_mode = args.iter().any(|a| a == "--test");
    let coverage = args.iter().any(|a| a == "--coverage");
    if test_mode && !funcs.iter().any(|f| f.is_test) {
        eprintln!(
            "sondc: no `test` blocks found: Sond requires tests giving at least 80% coverage \
             to build. Add `test \"...\" {{ ... }}` blocks (and `include \
             \"x86_64/linux/testing.snd\"`)."
        );
        return ExitCode::FAILURE;
    }
    if test_mode {
        funcs.retain(|f| f.name != "main");
        let min_coverage = args
            .iter()
            .find_map(|a| a.strip_prefix("--min-coverage="))
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(80);
        let harness = if coverage {
            sondc::testing::synth_coverage_harness(&funcs, min_coverage, cov_delegated)
        } else {
            sondc::testing::synth_harness(&funcs)
        };
        funcs.push(harness);
    } else {
        funcs.retain(|f| !f.is_test);
    }

    // RFC-0013 step 2: arenas map their blocks with Linux's mmap/munmap on x86-64. Refuse them on
    // every other target, by name, rather than emit those x86 instructions for it.
    if (pic16 || target_aarch64 || uefi || windows || freestanding) && sondc::uses_arenas(&funcs) {
        eprintln!(
            "sondc: `arena` blocks are supported on the x86-64 Linux host only; this target has no \
             mmap/munmap for them. Allocate with `heap_alloc` on this target."
        );
        return ExitCode::FAILURE;
    }
    // RFC-0028: `heap_alloc_ret_addr` hands out memory from a heap. A pic16 has none, so it refuses
    // the allocator by name rather than link one that cannot run there. A freestanding build keeps
    // it: `heap.snd` runs on the Linux system calls, which a static binary without libc still has.
    if pic16 && sondc::check::calls_function(&funcs, "heap_alloc_ret_addr") {
        eprintln!(
            "sondc: `heap_alloc_ret_addr` allocates on the heap, and this target has no heap. Use a \
             buffer declared in the program instead."
        );
        return ExitCode::FAILURE;
    }
    // The shared compilation pipeline: checks and desugars, used by both the
    // driver and the codegen test helpers so the two paths can never diverge.
    // The target name tells the shared pipeline which backend the program is for: a fork lowers to
    // x86_64 Linux syscall numbers, so it is refused for any other one.
    let lower_target = if pic16 {
        "pic16"
    } else if target_aarch64 {
        "aarch64"
    } else if windows {
        "windows"
    } else if uefi {
        "uefi"
    } else if freestanding {
        "freestanding"
    } else if debug {
        "host-debug"
    } else {
        "host"
    };
    // The file is named on every pipeline error, not just on the bounds one that used to carry
    // it: the checks now share one exit, and a compiler that says which file it is talking about
    // is the behaviour worth keeping when the two spellings meet.
    match sondc::vector::target_features_from_args(&args) {
        Ok(tf) => sondc::vector::apply_target_features(&mut funcs, &tf),
        Err(msg) => {
            eprintln!("sondc: {msg}");
            std::process::exit(1);
        }
    }
    // A method written in a file other than its struct's replaces or adds to the struct's own
    // (RFC-0031); that has to be settled before the program is checked as a whole.
    if let Err(msg) = sondc::extend::resolve(&mut funcs, &structs, &|line| {
        spans.locate_line(line).map(|l| l.file.display().to_string())
    }) {
        eprintln!("sondc: {input}: {msg}");
        return ExitCode::FAILURE;
    }
    if let Some(pins) = &pins
        && let Err(msg) = sondc::grants::check(pins, &funcs, &externs, &|line| {
            spans.locate_line(line).map(|l| l.file)
        })
    {
        eprintln!("sondc: {msg}");
        return ExitCode::FAILURE;
    }
    let warnings = match sondc::lower_program(
            &mut funcs,
            &mut globals,
            &mut structs,
            &enums,
            &externs,
            &watchers,
            &linear_kinds,
            lower_target,
        ) {
        Ok(w) => w,
        Err(msg) => {
        // The line numbers these checks carry are lines of the SPLICED text. Translate them back
        // into the file the line was written in, and name that file when it is not the entry:
        // `at line 7572` in a program whose longest file is 1201 lines is not a location.
        let (msg, named) = spans.fix_message_lines(&msg);
        if named {
            eprintln!("sondc: {msg}");
        } else {
            eprintln!("sondc: {input}: {msg}");
        }
        return ExitCode::FAILURE;
        }
    };
    // The stdlib's `run` forks then execs, which spawn or par cannot replace: its warning is the
    // one this build does not print. Any other fork, a user's own `run` included, still warns.
    let warnings: Vec<sondc::fork::ForkWarning> = warnings
        .into_iter()
        .filter(|w| !stdlib_run_forks(&spans, w))
        .collect();
    for w in &warnings {
        eprintln!("{}", w.message);
    }

    mark("lower");
    if emit_header {
        print!(
            "{}",
            sondc::header::emit_header(&src, &funcs, &structs, &globals, &ports)
        );
        return ExitCode::SUCCESS;
    }

    // A Sond program is a set of `fn` declarations. If parsing produced none, the
    // source starts with something else (e.g. a top-level `let`: module-level
    // statements are not supported). Fail clearly instead of emitting a broken
    // binary that references an undefined entry point.
    if funcs.is_empty() {
        eprintln!(
            "sondc: no functions found: a Sond program is made of `fn` declarations \
             (top-level statements such as `let` at module scope are not supported yet)"
        );
        return ExitCode::FAILURE;
    }

    // The oracle: prove the contracts before emitting anything. A postcondition
    // that cannot hold is a compile error, the program is rejected, not run.
    if let Err(e) = verify_with_globals(&funcs, &globals) {
        eprintln!("sondc: contract violation: {}", e.message);
        return ExitCode::FAILURE;
    }

    mark("verify");
    // Lower struct-field access in the contracts NOW, after the prover saw the source-level
    // form (`s.len`, readable), so the runtime guard codegen receives the lowered slot read.
    sondc::desugar::desugar_contracts(&mut funcs, &structs);

    // Give every shadowing `let` a binding (and frame slot) of its own, so an inner
    // `let n` no longer writes through the outer `n`'s slot and leave its value after
    // the block closes. Runs last: a pure, semantically-neutral rename of body locals.
    sondc::desugar::disambiguate_shadows(&mut funcs);

    // A coverage point's id means nothing to a person: it has to come back as the file and line
    // they can open. The spliced buffer knows where each of its lines came from; this carries it
    // through to the report the gate prints.
    // An empty scope means two different things and only the resolver can tell them apart: no
    // scope was decided (measure everything), or the entry delegated its whole denominator to
    // the gates next door (measure nothing).
    mark("desugar");
    let cov_scope_arg = if cov_scope.is_empty() && !cov_delegated {
        None
    } else {
        Some(&cov_scope)
    };
    let cov_locate = |line: u32| match spans.locate_line(line) {
        Some(loc) => format!("{}:{}", loc.file.display(), loc.line),
        None => format!("{input}:{line}"),
    };
    let asm = match std::panic::catch_unwind(|| {
        if pic16 {
            sondc::codegen::pic16::emit_pic16(&funcs)
        } else if uefi {
            emit_uefi_g(&globals, &structs, &funcs)
        } else if windows {
            emit_windows_g(&globals, &structs, &funcs, &externs)
        } else if freestanding {
            emit_freestanding_obf_g(&globals, &structs, &funcs, &obf)
        } else if (shared || object) && target_aarch64 {
            emit_shared_aarch64_g(&globals, &funcs)
        } else if shared || object {
            emit_shared_obf_g(&globals, &structs, &funcs, &obf)
        } else if coverage {
            emit_program_coverage_g(&globals, &structs, &funcs, cov_scope_arg, &cov_locate)
        } else if debug {
            emit_program_debug_g(&globals, &structs, &funcs)
        } else {
            emit_program_jobs_g(&globals, &structs, &funcs, &obf, jobs)
        }
    }) {
        Ok(a) => a,
        Err(e) => {
            match e.downcast_ref::<sondc::codegen::Unsupported>() {
                Some(u) => {
                    let msg = u.message_with(|line| match spans.locate_line(line) {
                        Some(loc) => format!("line {} of {}", loc.line, loc.file.display()),
                        None => format!("line {line}"),
                    });
                    eprintln!("sondc: error in {input}: {msg}");
                }
                None => eprintln!("sondc: unsupported construct in {input}: {}", panic_message(&e)),
            }
            return ExitCode::FAILURE;
        }
    };

    mark("codegen");
    // The PIC16 target assembles with `gpasm` into a flashable Intel HEX, a wholly different
    // toolchain from the x86 ELF/PE path below, so it short-circuits here.
    if pic16 {
        let asm_path = format!("{output}.asm");
        if let Err(e) = std::fs::write(&asm_path, &asm) {
            eprintln!("sondc: cannot write {asm_path}: {e}");
            return ExitCode::FAILURE;
        }
        // gpasm chooses output format from the last dot in the FULL output path
        // (directories included), so a dot in the directory name (e.g. a build
        // directory `foo.bar`) silently prevents .hex creation even with exit 0.
        // Always pass a path whose *file* ends in `.hex` so gpasm has no other
        // choice, and verify afterward that the file is actually on disk.
        let hex_path = ensure_pic16_output(&output);
        let pic16_status = Command::new("gpasm")
            .args(["-p", "p16f684"])
            .arg(&asm_path)
            .args(["-o", &hex_path])
            .status();
        let pic16_msg = match pic16_result(pic16_status, Path::new(&hex_path)) {
            Ok(msg) => msg,
            Err(e) => {
                eprintln!("sondc: {e}");
                return ExitCode::FAILURE;
            }
        };
        println!("{pic16_msg}");
        return ExitCode::SUCCESS;
    }

    let asm_path = format!("{output}.s");
    if let Err(e) = std::fs::write(&asm_path, &asm) {
        eprintln!("sondc: cannot write {asm_path}: {e}");
        return ExitCode::FAILURE;
    }

    // AArch64 target: the host has no ARM assembler, so link only when a cross/NDK `cc` is named
    // in `SONDC_AARCH64_CC` (e.g. the NDK's `aarch64-linux-android31-clang`). Otherwise keep the
    // `.s` and tell the caller to assemble it on the Android toolchain. Same C ABI as `--shared`.
    if target_aarch64 {
        match std::env::var("SONDC_AARCH64_CC") {
            Ok(cc) if !cc.is_empty() => {
                let args: Vec<String> = if object {
                    vec!["-c".into(), asm_path.clone(), "-o".into(), output.clone()]
                } else {
                    vec![
                        "-shared".into(),
                        "-nostdlib".into(),
                        "-Wl,-Bsymbolic".into(),
                        asm_path.clone(),
                        "-o".into(),
                        output.clone(),
                    ]
                };
                match Command::new(&cc).args(&args).status() {
                    Ok(s) if s.success() => {
                        let _ = std::fs::remove_file(&asm_path);
                        println!("sondc: wrote aarch64 binary `{output}` (via {cc})");
                        return ExitCode::SUCCESS;
                    }
                    Ok(_) => {
                        eprintln!("sondc: aarch64 assembler/linker ({cc}) failed");
                        return ExitCode::FAILURE;
                    }
                    Err(e) => {
                        eprintln!("sondc: could not run {cc}: {e}");
                        return ExitCode::FAILURE;
                    }
                }
            }
            _ => {
                println!(
                    "sondc: wrote aarch64 assembly `{asm_path}` \
                     (set SONDC_AARCH64_CC to an ARM64 cc to assemble+link, \
                     or assemble it on the Android/NDK toolchain)"
                );
                return ExitCode::SUCCESS;
            }
        }
    }

    // UEFI apps are PE32+/EFI (Microsoft ABI), linked with a PE toolchain;
    // everything else is a native ELF via `cc`.
    let status = if windows {
        // A console PE, linked by the same mingw toolchain the UEFI target uses. No `--subsystem`
        // flag: console is mingw's default, and it is what a tool that prints wants.
        Command::new("x86_64-w64-mingw32-gcc")
            .args(strip_link_args)
            .arg(&asm_path)
            .arg("-o")
            .arg(&output)
            .status()
    } else if uefi {
        Command::new("x86_64-w64-mingw32-gcc")
            .args(strip_link_args)
            .args(["-nostdlib", "-ffreestanding", "-e", "efi_main"])
            .args(["-Wl,--subsystem,10"])
            // The mingw linker defaults to marking the image DYNAMIC_BASE (ASLR)
            // but Sond emits no .reloc section, so the PE claims it is relocatable
            // while giving no relocations. Lenient loaders (OVMF) ignore this and
            // load at ImageBase, but a strict UEFI loader (VirtualBox's firmware)
            // refuses to hand off. Disable dynamic base + high-entropy VA so the
            // image is honestly load-at-ImageBase and boots on both.
            .args(["-Wl,--disable-dynamicbase", "-Wl,--disable-high-entropy-va"])
            .arg(&asm_path)
            .arg("-o")
            .arg(&output)
            .status()
    } else if object {
        // Assemble only. The result is an ordinary ELF relocatable that any toolchain can link
        // in: `cc prog.o main.c`, `ar rcs libX.a prog.o`, or cgo's LDFLAGS. Nothing from a C
        // runtime is needed, since Sond emits none.
        Command::new("cc")
            .arg("-c")
            .arg(&asm_path)
            .arg("-o")
            .arg(&output)
            .status()
    } else if shared {
        // A C-ABI shared object: position-independent, no C runtime (Sond is
        // libc-free), exported `pub fn` in the dynamic symbol table. Importable from
        // C/C++/Go/Rust/Python. Name it `libNAME.so` for link-time `-lNAME`.
        // `-Bsymbolic`: a call inside the object binds to the object's own definition. Every
        // library a program includes brings its `pub fn`s along, so two Sond objects in one
        // process export the same names; without it the dynamic linker sends one object's
        // internal calls to the other's copy (tests/shared_objects_bind_their_own_calls.rs).
        let flags: Vec<&str> = ["-shared", "-nostdlib", "-Wl,-Bsymbolic"]
            .into_iter()
            .chain(strip_link_args.iter().copied())
            .collect();
        link_asm(&asm_path, &output, &flags)
    } else {
        let mut flags: Vec<&str> = Vec::new();
        if freestanding {
            flags.extend(["-nostdlib", "-static"]);
        }
        flags.extend(strip_link_args.iter().copied());
        link_asm(&asm_path, &output, &flags)
    };
    match status {
        Ok(s) if s.success() => {
            // A relocatable `--object` is not linked, so the `--strip-all` above never ran on it;
            // and `--strip-all` would take the global (exported) symbols a linker still needs. Drop
            // only the unneeded ones (local + debug), keeping the exported `pub fn` for linking.
            if strip && object {
                let _ = Command::new("strip").arg("--strip-unneeded").arg(&output).status();
            }
            let _ = std::fs::remove_file(&asm_path);
            // Populate the cache so the next identical compile is instant.
            // A build that printed a warning is not cached: a warning must print on every compile,
            // and a cache hit returns before the checks that raise it.
            if let Some(cp) = cache_path.as_ref().filter(|_| warnings.is_empty()) {
                if let Some(parent) = cp.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(&output, cp);
            }
            println!("sondc: wrote native x86-64 binary `{output}`");
            ExitCode::SUCCESS
        }
        Ok(_) => {
            eprintln!("sondc: assembler/linker (cc) failed");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("sondc: could not run cc: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The cache path for a compile: `~/.cache/sond/build/<hash>-<target>`, where the
/// hash covers the resolved source, the target, the active feature set, and a
/// fingerprint of `sondc` itself (so a newer compiler invalidates stale artifacts).
///
/// The feature set belongs in the key because two builds of the SAME resolved source can differ
/// only by `--feature`: feature gating of a top-level item happens in the parser, after resolution,
/// so the spliced source is identical with and without the feature. Leaving it out let the second
/// build copy the first one's binary.
/// True for the warning of the stdlib's own `run` (lib/x86_64/linux/proc.snd): the function is
/// named `run` and its line is in that file.
fn stdlib_run_forks(spans: &sondc::resolve::SpanMap, w: &sondc::fork::ForkWarning) -> bool {
    w.func == "run"
        && spans
            .locate_line(w.line)
            .is_some_and(|loc| loc.file.ends_with("lib/x86_64/linux/proc.snd"))
}

fn build_cache_path(src: &str, target: &str, features: &[String]) -> Option<std::path::PathBuf> {
    use std::hash::{Hash, Hasher};
    let home = std::env::var_os("HOME")?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    src.hash(&mut h);
    target.hash(&mut h);
    // Order-independent: `--feature a --feature b` and the reverse are the same build.
    let mut feats = features.to_vec();
    feats.sort();
    feats.dedup();
    feats.hash(&mut h);
    if let Ok(exe) = std::env::current_exe()
        && let Ok(m) = std::fs::metadata(&exe)
    {
        m.len().hash(&mut h);
        if let Ok(mt) = m.modified()
            && let Ok(d) = mt.duration_since(std::time::UNIX_EPOCH)
        {
            d.as_secs().hash(&mut h);
        }
    }
    let mut p = std::path::PathBuf::from(home);
    p.push(".cache/sond/build");
    p.push(format!("{:016x}-{target}", h.finish()));
    Some(p)
}

/// Extracts the human-readable message from a caught panic payload.
fn panic_message(e: &Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<String>()
        .cloned()
        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "unsupported construct".to_string())
}

/// Prints one refusal of the source with its position translated into the files the author wrote
/// (the compiler parsed a splice of them all). When nothing maps the position (a lone file, or
/// text appended after resolution), the parsed-text number is printed against the named input,
/// which is still better than saying nothing about where.
fn report_positioned(
    spans: &sondc::resolve::SpanMap,
    input: &str,
    line: u32,
    col: u32,
    message: &str,
) {
    match spans.locate(line, col) {
        Some(loc) if loc.col > 0 => eprintln!(
            "sondc: parse error in {}:{}:{}: {message}",
            loc.file.display(),
            loc.line,
            loc.col
        ),
        Some(loc) => eprintln!(
            "sondc: parse error in {}:{}: {message}",
            loc.file.display(),
            loc.line
        ),
        None => {
            if line > 0 && col > 0 {
                eprintln!("sondc: parse error in {input}:{line}:{col}: {message}");
            } else if line > 0 {
                eprintln!("sondc: parse error in {input}:{line}: {message}");
            } else {
                eprintln!("sondc: parse error in {input}: {message}");
            }
        }
    }
}

/// The number of threads that emit a program's functions: `-j N`, `--jobs N` or `--jobs=N`, else the
/// `SONDC_JOBS` variable, else the available cores. The output does not depend on it. Zero is refused.
fn jobs_from_args(args: &[String]) -> Result<usize, String> {
    let flag = args.iter().enumerate().find_map(|(i, a)| {
        if a == "-j" || a == "--jobs" {
            Some(args.get(i + 1).cloned().unwrap_or_default())
        } else {
            a.strip_prefix("--jobs=").map(str::to_string)
        }
    });
    let raw = flag.or_else(|| std::env::var("SONDC_JOBS").ok());
    let Some(raw) = raw else {
        return Ok(std::thread::available_parallelism().map_or(1, |n| n.get()));
    };
    match raw.trim().parse::<usize>() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err(format!("the job count must be a number of at least 1, got `{raw}`")),
    }
}

/// Assembles `asm` to an object named after the output, then links it with `flags`. Linking the
/// `.s` in one `cc` step makes gcc name its object after a random temporary file, and that name is
/// written into the binary's symbol table, so two builds of one program differed. Named this way,
/// the binary depends on the program and the output path only.
fn link_asm(asm: &str, output: &str, flags: &[&str]) -> std::io::Result<std::process::ExitStatus> {
    let obj = format!("{output}.o");
    let assembled = Command::new("cc").args(["-c", asm, "-o", &obj]).status()?;
    if !assembled.success() {
        let _ = std::fs::remove_file(&obj);
        return Ok(assembled);
    }
    let linked = Command::new("cc").args(flags).arg(&obj).arg("-o").arg(output).status();
    let _ = std::fs::remove_file(&obj);
    linked
}

fn parse_output_flag(args: &[String]) -> Option<String> {
    args.iter()
        .position(|a| a == "-o")
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// A per-build base byte for the rotating string cipher. Drawn from the OS when it will give it and
/// from the clock when it will not, so two builds of the same source encrypt differently. Forced
/// nonzero so the first byte of every literal is actually masked.
fn obf_key() -> u8 {
    use std::io::Read;
    let mut b = [0u8; 1];
    let raw = if let Ok(mut f) = std::fs::File::open("/dev/urandom")
        && f.read_exact(&mut b).is_ok()
    {
        b[0]
    } else {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| (d.as_nanos() & 0xff) as u8)
            .unwrap_or(0x5A)
    };
    raw | 1
}

fn default_output(input: &str) -> String {
    Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("a")
        .to_string()
}

/// Pic16/gpasm always produces Intel HEX.  gpasm decides the output extension by looking at the
/// last dot in the *full* output path (directory components included), so a dot in the directory
/// name (e.g. a build directory `foo.bar`) can silently prevent `.hex` creation.  We always pass a path
/// whose **file** ends in `.hex` so gpasm has no other option.  If the user already asked for
/// `.hex` we do not double it.
fn ensure_pic16_output(user_output: &str) -> String {
    if user_output.to_lowercase().ends_with(".hex") {
        user_output.to_string()
    } else {
        format!("{user_output}.hex")
    }
}

/// Turns the assembler's outcome into what the user is told, given the HEX path that was
/// asked for. Split out of `main` so it can be tested without ever running gpasm.
///
/// The case that matters is the third one: gpasm exits 0 whether or not it wrote anything,
/// so success is only success once the file is on disk.
///
/// - could not even be launched -> tell the user to install gputils
/// - ran and failed            -> report the failure, without looking at the disk
/// - ran, succeeded, no file   -> an error naming the file that is missing
/// - ran, succeeded, file there -> the message announcing it
fn pic16_result(
    status: std::io::Result<std::process::ExitStatus>,
    hex_path: &std::path::Path,
) -> Result<String, String> {
    let hex_display = hex_path.display().to_string();
    let s = status.map_err(|e| format!("sondc: cannot run gpasm (install gputils): {e}"))?;

    if !s.success() {
        return Err(format!(
            "sondc: gpasm failed to assemble (exit code: {})",
            s.code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        ));
    }

    if !hex_path.exists() {
        return Err(format!(
            "sondc: gpasm returned success but `{hex_display}` does not exist"
        ));
    }

    Ok(format!(
        "sondc: wrote PIC16F684 Intel HEX `{hex_display}` (flash it to the chip)"
    ))
}

#[cfg(test)]
mod pic16_assemble_tests {
    use super::*;
    use std::io;
    use std::process::ExitStatus;

    // A real exit status that succeeded.
    fn success_exit_status() -> ExitStatus {
        Command::new("true").status().expect("true ran")
    }

    // A real exit status that failed.
    fn failure_exit_status() -> ExitStatus {
        Command::new("false").status().expect("false ran")
    }

    #[test]
    fn gpasm_success_but_hex_missing_returns_error_naming_path() {
        let hex_path = std::env::temp_dir().join(format!(
            "sondc_test_no_file_8f3a_2c4d-{}.hex",
            std::process::id()
        ));
        if hex_path.exists() {
            let _ = std::fs::remove_file(&hex_path);
        }
        // Make sure it truly is not there.
        let _ = std::fs::remove_file(&hex_path);
        let result = pic16_result(Ok(success_exit_status()), &hex_path);
        assert!(
            result.is_err(),
            "the assembler succeeded but the file is missing: must be an error; got {result:?}"
        );
        let err = result.unwrap_err();
        assert!(
            err.contains("does not exist"),
            "the error must say the file does not exist; got: {err}"
        );
        assert!(
            err.contains("sondc:"),
            "the error must carry the `sondc:` prefix; got: {err}"
        );
    }

    #[test]
    fn gpasm_success_and_hex_exists_returns_ok_naming_path() {
        let hex = std::env::temp_dir().join(format!(
            "sondc_test_exists_a1b2_7e9f-{}.hex",
            std::process::id()
        ));
        // Create the file; removed at the end of the test.
        std::fs::write(&hex, ":020000040000FA02").unwrap();
        let result = pic16_result(Ok(success_exit_status()), &hex);
        assert!(
            result.is_ok(),
            "the file is there: must be Ok; got {result:?}"
        );
        let msg = result.unwrap();
        assert!(
            msg.contains("wrote") && msg.contains(&hex.display().to_string()),
            "the success message must name the file it wrote; got: {msg}"
        );
        assert!(
            msg.contains("sondc:"),
            "the message must carry the `sondc:` prefix; got: {msg}"
        );
        let _ = std::fs::remove_file(&hex);
    }

    #[test]
    fn gpasm_failure_returns_error_without_checking_disk() {
        let hex_path = std::env::temp_dir().join(format!(
            "sondc_test_fail_c3d4_a5b6-{}.hex",
            std::process::id()
        ));
        // The file is deliberately absent: a failed run must not look at the disk at all.
        let result = pic16_result(Ok(failure_exit_status()), &hex_path);
        assert!(
            result.is_err(),
            "a failed assembler run must be an error; got {result:?}"
        );
        let err = result.unwrap_err();
        assert!(
            err.contains("failed") || err.contains("exit"),
            "the error must say gpasm failed; got: {err}"
        );
    }

    #[test]
    fn gpasm_cannot_run_returns_install_gputils_error() {
        let hex_path = std::env::temp_dir().join(format!(
            "sondc_test_norun_e5f6_c7d8-{}.hex",
            std::process::id()
        ));
        let io_err = io::Error::new(io::ErrorKind::NotFound, "gpasm: No such file or directory");
        let result = pic16_result(Err(io_err), &hex_path);
        assert!(
            result.is_err(),
            "gpasm cannot be spawned -> error; result={result:?}"
        );
        let err = result.unwrap_err();
        assert!(
            err.to_lowercase().contains("gputils") || err.to_lowercase().contains("gpasm"),
            "the error must point at gputils/gpasm; got: {err}"
        );
    }
}

#[cfg(test)]
mod pic16_output_tests {
    use super::*;

    #[test]
    fn no_dot_in_name_becomes_hex() {
        let out = ensure_pic16_output("myprog");
        assert_eq!(out, "myprog.hex");
    }

    #[test]
    fn dot_in_directory_does_not_clobber_extension() {
        // A directory name like "project.pic-build" has a dot but the file has none.
        let out = ensure_pic16_output("/work/pic/build/x");
        assert_eq!(out, "/work/pic/build/x.hex");
    }

    #[test]
    fn user_already_provided_hex_no_double() {
        let out = ensure_pic16_output("output.hex");
        assert_eq!(out, "output.hex");
    }

    #[test]
    fn user_already_provided_uppercase_hex_no_double() {
        let out = ensure_pic16_output("output.HEX");
        assert_eq!(out, "output.HEX");
    }

    #[test]
    fn dot_in_directory_with_different_extension_requested() {
        // User asked for .cod but pic16 always writes .hex.
        let out = ensure_pic16_output("/path/to/dir.with.dots/output.cod");
        assert_eq!(out, "/path/to/dir.with.dots/output.cod.hex");
    }

    #[test]
    fn only_filename_no_extension() {
        let out = ensure_pic16_output("blink");
        assert_eq!(out, "blink.hex");
    }

    #[test]
    fn relative_path_with_dir_dot() {
        let out = ensure_pic16_output("adir.d/x");
        assert_eq!(out, "adir.d/x.hex");
    }
}

/// What the panic hook prints for a compiler panic: the message, and the place in the compiler's
/// source where it happened. The program the user wrote is not blamed for it.
pub fn crash_report(msg: &str, location: &str) -> String {
    format!(
        "sondc: internal compiler error: {msg}\n  at {location}\n  \
         (a bug in the compiler, not necessarily in the program)"
    )
}

#[cfg(test)]
mod crash_report_tests {
    use super::crash_report;

    #[test]
    fn a_panic_names_its_message_and_where_in_the_compiler_it_happened() {
        let report = crash_report("index out of bounds", "src/desugar.rs:580:9");
        assert!(report.contains("internal compiler error"), "{report}");
        assert!(report.contains("index out of bounds"), "{report}");
        assert!(report.contains("src/desugar.rs:580:9"), "{report}");
    }
}

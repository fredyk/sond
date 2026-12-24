// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `sondc`: the reference compiler for the Sond language.
//!
//! Built bottom-up with strict TDD (red → green → refactor): first the lexer
//! (tokenizer), then the parser (AST), then the contract verifier. Each layer
//! is driven by tests that fail before the implementation exists.

pub mod ast;
pub mod check;
pub mod codegen;
pub mod debug_agent;
pub mod debug_symtab;
pub mod decimal;
pub mod deref;
pub mod fixed;
pub mod effects;
pub mod explain;
pub mod generic_bounds;
pub mod generics;
pub mod grants;
pub mod spill;
pub mod heap_slice;
pub mod iface;
pub mod uninit_ptr;
pub mod lambda;
pub mod desugar;
pub mod eval;
pub mod intrinsics;
pub mod fork;
pub mod free;
pub mod c_header;
pub mod header;
pub mod lexer;
pub mod money;
pub mod old_values;
pub mod quantifiers;
pub mod parser;
pub mod pkg;
pub mod ports;
pub mod ptrcheck;
pub mod extend;
pub mod inherit;
pub mod races;
pub mod replicated;
pub mod deps;
pub mod sha256;
pub mod resolve;
pub mod scratch;
pub mod testing;
pub mod token;
pub mod transaction;
pub mod transaction_effects;
pub mod typeck;
pub mod vector;
pub mod verify;
pub mod watch;

/// The `sondc` flags that ASK about a file instead of compiling it: they answer on stdout and
/// produce no artefact.
///
/// It lives here, in one place, because the driver's cache hit copies a binary to `output`
/// (without `-o`, the source's base name in the caller's directory) and returns BEFORE the
/// question is read. That was fixed once by naming `--entry-info` by hand, and `--emit-header`
/// was left out: with a warm cache, `tools/install.sh` published the line "sondc: wrote native
/// x86-64 binary ..." as a header. A list is the only thing that also covers the next one.
pub const QUERIES: &[&str] = &["--entry-info", "--emit-header", "--emit-c-header", "--pkg-key"];

use ast::{EnumDef, Function, Global, LinearKind, Signature, StructDef, Type, Watcher};
use std::collections::HashSet;

/// The feature set `sondc --feature=NAME` turned on, in command-line order with duplicates removed.
///
/// The value uses the `=` form, matching the existing `--min-coverage=` flag: the driver's search
/// for the positional source file takes the first argument that does not start with `-`, so a
/// space-separated `--feature NAME` would be read as the source file. The `=` form is skipped by
/// that search for free and needs no change to it.
pub fn feature_flags_from_args(args: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in args {
        if let Some(name) = a.strip_prefix("--feature=")
            && !name.is_empty()
            && !out.iter().any(|n| n == name)
        {
            out.push(name.to_string());
        }
    }
    out
}

/// Rejects a `--feature=NAME` whose NAME no `feature NAME;` declares. A gate reference to an
/// undeclared feature is caught in the parser; this is the other direction, so a typo on the
/// command line cannot silently select nothing (and quietly ship the wrong variant).
pub fn validate_active_features(
    active: &[String],
    declared: &HashSet<String>,
) -> Result<(), String> {
    for name in active {
        if !declared.contains(name) {
            let mut known: Vec<&str> = declared.iter().map(|s| s.as_str()).collect();
            known.sort_unstable();
            let known = if known.is_empty() {
                "the program declares no features".to_string()
            } else {
                format!("declared features are: {}", known.join(", "))
            };
            return Err(format!(
                "--feature={name}: no `feature {name};` is declared ({known})"
            ));
        }
    }
    Ok(())
}

/// The shared compilation pipeline: checks and desugars run between parsing
/// and code generation. Called by both the `sondc` driver (`main.rs`) and the
/// test helpers (`codegen/testutil.rs`) so the two paths can never diverge.
///
/// `target` is `"host"`, `"freestanding"`, `"uefi"`, `"windows"`, `"shared"`,
/// `"object"`, `"pic16"`, or `"host-debug"`: the same target tag the driver
/// computes from CLI flags. The only target-gated check today is PIC16
/// (`check_pic16_constraints`), which fires when `target == "pic16"`.
///
/// Order matters: `lower_array_len` before the constant checks so `a.len`
/// looks like a constant; `lower_slice_ranges` after it but before struct
/// lowering; `inject_builtin_structs` before `lower_slice_ranges` so the
/// `Slice` struct exists when ranges are lowered; enum desugaring before
/// struct desugaring; contract lowering AFTER verification (the prover sees
/// source-level `s.len`, the codegen sees the lowered slot read).
pub use check::uses_arenas;

/// Records a failed check so the checks after it still run: a file reports every failing check,
/// not only the first one. The errors keep the order of the pipeline, so the output is stable.
fn record(errors: &mut Vec<String>, result: Result<(), String>) {
    if let Err(e) = result {
        errors.push(e);
    }
}

/// Runs a check that reads one function at a time, once per function, so every function that
/// fails reports its own error. Only checks that need no other function's signature or body go
/// through here; the rest see the whole program.
fn record_each(
    errors: &mut Vec<String>,
    funcs: &[Function],
    check: impl Fn(&[Function]) -> Result<(), String>,
) {
    for f in funcs {
        record(errors, check(std::slice::from_ref(f)));
    }
}

/// The aarch64 backend does not return a struct of three or more words yet: that return needs the
/// hidden buffer parameter the desugar adds, and that backend does not write it. The program is
/// refused here with a compile error, rather than emitted with a wrong return.
fn refuse_wide_struct_returns(funcs: &[Function], structs: &[StructDef], target: &str) -> Result<(), String> {
    if target != "aarch64" {
        return Ok(());
    }
    let words = desugar::struct_words(structs);
    for f in funcs {
        if let Some(Type::Named(tn)) = &f.ret
            && let Some(&n) = words.get(tn.as_str()).filter(|&&n| n >= 3)
        {
            return Err(format!(
                "`{}` returns the struct `{tn}` of {n} words by value: the aarch64 target does not \
                 return a struct of three or more words yet (open work item: aarch64 struct returns)",
                f.name
            ));
        }
    }
    Ok(())
}

/// A stopwatch for the driver's passes. With `SONDC_TIMINGS` set, each `mark(pass)` prints the
/// time since the previous mark as `sondc-timing: PASS SECS` on stderr; without it, it does nothing.
pub fn timing_clock() -> impl FnMut(&str) {
    let on = std::env::var_os("SONDC_TIMINGS").is_some();
    let mut last = std::time::Instant::now();
    move |pass: &str| {
        if on {
            eprintln!("sondc-timing: {pass} {:.3}s", last.elapsed().as_secs_f64());
        }
        last = std::time::Instant::now();
    }
}

pub fn lower_program(
    funcs: &mut Vec<Function>,
    globals: &mut [Global],
    structs: &mut Vec<StructDef>,
    enums: &[EnumDef],
    externs: &[Signature],
    watchers: &[Watcher],
    linear_kinds: &[LinearKind],
    target: &str,
) -> Result<Vec<fork::ForkWarning>, String> {
    let mut mark = timing_clock();
    // RFC-0022 part B: transactions become loops and driver calls before anything else reads the
    // program. The driver runs this right after parsing; a provider method spliced since then is
    // lowered here, and a program with no transaction is left untouched.
    transaction::lower(funcs, enums, globals)?;
    // RFC-0028 section 7: `Pointer`, the address `heap_alloc_ret_addr` hands back, is a struct
    // every pass sees from here on, the pointer pass first.
    desugar::inject_pointer_struct(funcs, structs);
    // ── fork blocks (source form) ───────────────────────────────────────
    // A fork is checked and rewritten into ordinary Sond FIRST: every later pass sees no fork.
    // Its warnings (a hand-made fork) are returned for the caller to print.
    // RFC-0023: the decimal rules are checked and the type is erased before anything sees it.
    inherit::check(funcs, structs)?;
    effects::lower_scopes(funcs, structs)?;
    fixed::lower(funcs, structs)?;
    uninit_ptr::check_params(funcs, structs)?;
    uninit_ptr::lower(funcs, structs)?;
    free::lower_free(funcs, structs, externs)?;
    let warnings = fork::lower_forks(funcs, target)?;
    refuse_wide_struct_returns(funcs, structs, target)?;
    // RFC-0019: the watchers become functions and the writes to watched variables call them. It runs
    // right after the fork rewrite (so a write inside a fork body is seen in its generated function)
    // and before the checks, so they see the generated functions and their guarded calls like any others.
    watch::lower_watchers(funcs, globals, structs, enums, externs, watchers)?;
    // RFC-0001 §4.18: `old(e)` in an `ensures` becomes a copy taken on entry, before the checks
    // see the body, so the prover and the run-time guard both read that copy.
    // RFC-0001 §4.5: a quantifier over a range known when the program is read is written out.
    quantifiers::lower(funcs, globals)?;
    old_values::lower(funcs)?;
    mark("forks-watchers");
    // ── checks (pre-desugar) ─────────────────────────────────────────────
    // Every failing check is recorded and the rest still run, so one compile reports all of a
    // file's errors (at least one per function for the per-function checks). The desugar that
    // follows assumes a valid program, so a file with errors stops here with all of them.
    // The size of one element of each struct, for every pass that lays out an array of structs.
    desugar::register_struct_elems(structs);
    let mut errors: Vec<String> = Vec::new();
    record(&mut errors, check::check_undeclared_variables(funcs, globals, enums));
    mark("checks-scope");
    // RFC-0013 step 2: memory from an arena does not outlive the arena it came from.
    record(&mut errors, check::check_arena_escapes(funcs));
    mark("arena-escapes");
    check::resolve_view_lengths(funcs, globals);
    mark("view-lengths");
    spill::lower(funcs);
    record(&mut errors, check::check_stack_views(funcs));
    mark("stack-views");
    record(&mut errors, check::check_no_duplicate_functions(funcs));
    record(&mut errors, check::check_spawn_not_in_loop(funcs));
    record(&mut errors, effects::check_declared_effects(funcs, externs));
    record(&mut errors, check::check_call_arity(funcs));
    mark("call-arity");
    record(&mut errors, check::check_calls_resolve(funcs, externs, structs, enums));
    mark("calls-resolve");
    record(&mut errors, vector::check_vector_types(funcs, structs, globals, externs));
    mark("vector-types");
    record_each(&mut errors, funcs, check::check_unreachable_statements);
    mark("checks-flow");
    record(&mut errors, check::check_par_let_arity(funcs));
    record(&mut errors, check::check_par_confluence(funcs, globals));
    mark("par-confluence");
    record_each(&mut errors, funcs, check::check_graph_acyclic);
    mark("graph-acyclic");
    record(&mut errors, check::check_no_process_exit_in_spawn(funcs));
    record(&mut errors, check::check_no_close_fd_after_spawn(funcs));
    // RFC-0013 step 1: a value of a linear kind (`linear type T`) is owed exactly one consuming
    // use: one `close_fd` for a descriptor. Zero uses on a path is a leak, a second is a
    // use-after-close; branches merge, loops return or refuse. It runs next to the other
    // flow-sensitive check, before the desugar, where the `let` annotations are the author's own.
    record(&mut errors, check::check_linear_uses(funcs, linear_kinds));
    record_each(&mut errors, funcs, check::check_no_use_after_send);
    record(&mut errors, check::check_syscall_retry_has_an_exit(funcs));
    record(&mut errors, check::check_no_raw_access_to_declared_buffers(funcs, globals));
    // A pointer is its own type: no implicit integer<->pointer conversion anywhere, and the only
    // bridge is the explicit `ptr_from_int` / `int_from_ptr`. Runs on the source AST, before
    // struct lowering, so field/struct-literal types are still visible.
    record(&mut errors, ptrcheck::check_pointer_types_and_unsafe_ops(funcs, globals, externs, structs));
    record(&mut errors, check::check_receiver_kinds(funcs));
    record(&mut errors, check::check_declaration_kinds(funcs));
    record(&mut errors, check::check_struct_mutability(funcs, structs));
    // Exhaustiveness: every `match` must cover all of its enum's variants
    // (checked on the original `match`, before it is lowered to if/else).
    record_each(&mut errors, funcs, |fs| check::check_enum_matches(fs, enums));
    mark("checks-match");
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    // RFC-0022: the money surface has been checked; a literal becomes its minor-unit integer and
    // the bridges `money_minor` / `money_from_minor` become their argument, and `+ - *` on an
    // amount becomes its trapping intrinsic.
    // RFC-0026: `*p` / `*p = v` and `ptr_of` take their width from the pointee and become the
    // sized loads and stores. The pointer pass above has already refused them in a normal file.
    deref::lower_deref(funcs, globals, structs)?;
    let money_typer = ptrcheck::Typer::new(funcs, globals, externs, structs);
    money::lower_money(funcs, globals, &money_typer);
    heap_slice::lower(funcs);

    // ── desugar (phase 1) ────────────────────────────────────────────────
    // The built-in `Slice { ptr, len }` fat pointer is available to every program.
    desugar::inject_builtin_structs(structs);
    // `a.len` on a fixed-size array lowers to its constant size. Done before
    // the constant checks so `a[a.len]` is seen as `a[N]` (a provable
    // out-of-bounds) and `for i < a.len` as `for i < N`.
    desugar::lower_array_len(funcs, globals);
    // A slice range `s[lo:hi]` lowers to a sub-`Slice` view. After `a.len`
    // (so an array's `.len` is a constant), before the constant checks and
    // struct lowering.
    desugar::lower_slice_ranges(funcs, globals, structs)?;
    mark("desugar-1");

    // ── checks (post-first-desugar) ──────────────────────────────────────
    // (C) on-ramp for #3 (RFC-0012): a `+`/`-`/`*` of constants that overflows
    // i64 is a compile error, the non-breaking first step of checked-by-default
    // arithmetic.
    let mut errors: Vec<String> = Vec::new();
    record_each(&mut errors, funcs, check::check_constant_overflow);
    // (C) on-ramp for #2 (RFC-0012): text has a type: a string literal binds to
    // `string`, never to a bare address.
    record(&mut errors, check::check_string_literal_types(funcs, globals));
    // PIC16-specific constraints: the backend stores each local/parameter in one
    // byte and only emits 8-bit immediates. Values that do not fit must be
    // rejected before codegen, never silently truncated.
    if target == "pic16" {
        record_each(&mut errors, funcs, check::check_pic16_constraints);
    }
    let string_globals: HashSet<String> = globals
        .iter()
        .filter(|g| matches!(g.init, ast::Expr::Str(_)))
        .map(|g| g.name.clone())
        .collect();
    record(&mut errors, check::check_module_string_indexing(funcs, &string_globals));
    record(&mut errors, check::check_constant_bounds(funcs, globals));
    // Reject inverted range loops: `for i in a..b` where a > b means the body
    // never executes.
    record_each(&mut errors, funcs, check::check_for_range_bounds);
    mark("checks-2");
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }

    // ── desugar (phase 2) ────────────────────────────────────────────────
    // A payloaded enum lowers to a synthetic `{__tag, __payload}` struct,
    // append those to the struct set so `desugar_structs` lowers the enum's
    // field access and layout.
    let synth = desugar::desugar_enums(funcs, enums);
    mark("desugar-enums");
    structs.extend(synth);
    // Materialize struct literals used in expression position (call args,
    // branch tails) into temps, so a constructor works anywhere, before the
    // struct pass lowers them.
    desugar::hoist_struct_literals(funcs);
    let struct_globals = desugar::lower_struct_globals(funcs, globals, structs)?;
    desugar::desugar_structs_with_globals(funcs, structs, &struct_globals);
    mark("desugar-structs");

    Ok(warnings)
}

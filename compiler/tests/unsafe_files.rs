// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0025: raw memory and the machine are reached only from a file that says so.
//!
//! In a normal file `peek*` / `poke*` and pointer arithmetic are refused, and so are
//! `ptr_from_int`, `asm` and `syscall`. A file whose first item is the line `unsafe` may use all
//! of them. The declaration covers the functions written in that file and nothing else: a normal
//! file that includes an unsafe one stays normal, and an unsafe file does not lend its permission
//! to the files it includes. Inside an unsafe file the raw operations sit in `unsafe { .. }` blocks
//! of at most 20 lines (RFC-0025 section 6), each a scope of its own; `unsafe fn` is not Sond.
//! Every case goes through the real `sondc` binary.

use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("unsafe-files-{}-{}", std::process::id(), case));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
    dir
}

fn write(dir: &Path, name: &str, content: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, content).expect("the test source must be writable");
    p
}

fn run_sondc(entry: &Path) -> (bool, String) {
    let out_bin = entry.with_extension("bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(entry)
        .arg("-o")
        .arg(&out_bin)
        .output()
        .expect("sondc must be runnable");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let _ = std::fs::remove_file(&out_bin);
    (out.status.success(), said)
}

fn refuse(entry: &Path) -> String {
    let (ok, said) = run_sondc(entry);
    assert!(!ok, "`{}` must NOT compile, but sondc accepted it:\n{said}", entry.display());
    said
}

fn accept(entry: &Path) {
    let (ok, said) = run_sondc(entry);
    assert!(ok, "`{}` must compile, but sondc refused it:\n{said}", entry.display());
}

fn refused_alone(case: &str, src: &str) -> String {
    let dir = case_dir(case);
    refuse(&write(&dir, "prog.snd", src))
}

fn accepted_alone(case: &str, src: &str) {
    let dir = case_dir(case);
    accept(&write(&dir, "prog.snd", src));
}

#[test]
fn every_width_of_the_star_is_refused_in_a_normal_file_and_the_typed_forms_are_named() {
    for (name, call) in [
        ("load", "*p"),
        ("store", "*p = 1\n    0"),
    ] {
        let src = format!(
            "fn f(p: u8[]) -> i64 {{\n    {call}\n}}\nfn main() -> i64 {{\n    let mut b: u8[8]\n    f(b[0:8])\n}}\n"
        );
        let said = refused_alone(name, &src);
        assert!(said.contains("E2501"), "`{name}` must be refused with E2501:\n{said}");
        assert!(
            said.contains("b[i]") && said.contains("*Struct") && said.contains("`unsafe`"),
            "the refusal must point at the typed forms and at the `unsafe` declaration:\n{said}"
        );
    }
}

#[test]
fn pointer_arithmetic_is_refused_in_a_normal_file() {
    let cases = [
        ("ptr-plus", "fn f(p: u8[]) -> u8[] {\n    p + 1\n}\nfn main() -> i64 { 0 }\n", "p + 1"),
        (
            "slice-plus",
            "fn f(b: u8[]) -> i64 {\n    let q = b + 4\n    0\n}\nfn main() -> i64 { 0 }\n",
            "b + 4",
        ),
        (
            "array-plus",
            "fn main() -> i64 {\n    let mut b: u8[16]\n    let q = 8 + b\n    0\n}\n",
            "8 + b",
        ),
        (
            "ptr-minus",
            "fn f(p: u8[], q: u8[]) -> i64 {\n    let d = p - q\n    0\n}\nfn main() -> i64 { 0 }\n",
            "p - q",
        ),
    ];
    for (case, src, written) in cases {
        let said = refused_alone(case, src);
        assert!(said.contains("E2502"), "`{written}` must be refused with E2502:\n{said}");
        assert!(said.contains(written), "the refusal must quote `{written}`:\n{said}");
        assert!(said.contains("[lo:hi]"), "the refusal must name the sub-view form:\n{said}");
    }
}

#[test]
fn ptr_from_int_asm_and_syscall_are_refused_in_a_normal_file() {
    let cases = [
        ("ptr_from_int", "fn main() -> i64 {\n    let p: u8[] = ptr_from_int(4096, 8)\n    0\n}\n"),
        ("asm", "fn main() -> i64 {\n    asm(\"nop\")\n    0\n}\n"),
        ("syscall", "fn main() -> i64 {\n    syscall(39)\n}\n"),
    ];
    for (name, src) in cases {
        let said = refused_alone(name, src);
        assert!(said.contains("E2503"), "`{name}` must be refused with E2503:\n{said}");
        assert!(said.contains(&format!("`{name}`")), "the refusal must name `{name}`:\n{said}");
        assert!(said.contains("`unsafe`"), "the refusal must name the declaration:\n{said}");
    }
}

#[test]
fn the_refusal_points_at_the_line_that_breaks_the_rule() {
    let said = refused_alone(
        "line",
        "fn main() -> i64 {\n    let a = 1\n    let b = 2\n    syscall(39)\n}\n",
    );
    assert!(said.contains("line 4"), "the refusal must point at line 4:\n{said}");
}

#[test]
fn a_file_declared_unsafe_may_use_all_of_them() {
    accepted_alone(
        "declared",
        "// Raw access to the machine, on purpose.\n\nunsafe\n\nfn f(s: string) -> i64 {\n    unsafe {\n        *(s.utf8 as *u8) = 7\n        *((s.utf8 + 1) as *u8)\n    }\n}\nfn main() -> i64 {\n    unsafe {\n        let q: u8[] = ptr_from_int(4096, 8)\n        asm(\"nop\")\n    }\n    let pid = unsafe { syscall(39) }\n    pid\n}\n",
    );
}

#[test]
fn the_declaration_may_end_with_a_semicolon() {
    accepted_alone("semicolon", "unsafe;\nfn main() -> i64 {\n    unsafe { syscall(39) }\n    0\n}\n");
}

#[test]
fn the_typed_forms_stay_allowed_in_a_normal_file() {
    accepted_alone(
        "typed",
        "struct Pair { a: i64, b: i64 }\nfn set(p: *Pair) {\n    p.a = 3\n}\nfn main() -> i64 {\n    let mut b: u8[8]\n    b[1] = 7\n    let v: u8[] = b[1:4]\n    let mut q = Pair { a: 0, b: 0 }\n    set(q)\n    if v[0] == 7 { return q.a - 3 }\n    1\n}\n",
    );
}

#[test]
fn a_normal_file_that_includes_an_unsafe_one_stays_normal() {
    let dir = case_dir("includer");
    write(
        &dir,
        "sys.snd",
        "unsafe\n\npub fn getpid() -> i64 {\n    unsafe { syscall(39) }\n}\n",
    );
    // Calling the wrapper is fine: the permission stays inside the wrapper.
    accept(&write(
        &dir,
        "ok.snd",
        "include \"sys.snd\"\nfn main() -> i64 {\n    if getpid() > 0 { return 0 }\n    1\n}\n",
    ));
    // Writing the syscall itself is not, even with the unsafe file included.
    let said = refuse(&write(
        &dir,
        "bad.snd",
        "include \"sys.snd\"\nfn main() -> i64 {\n    syscall(39)\n}\n",
    ));
    assert!(said.contains("E2503"), "the includer must stay normal:\n{said}");
}

#[test]
fn an_unsafe_file_does_not_lend_its_permission_to_the_files_it_includes() {
    let dir = case_dir("included");
    write(&dir, "helper.snd", "pub fn first(p: u8[]) -> i64 {\n    *p\n}\n");
    let said = refuse(&write(
        &dir,
        "low.snd",
        "unsafe\ninclude \"helper.snd\"\nfn main() -> i64 {\n    let mut b: u8[4]\n    first(b[0:4])\n}\n",
    ));
    assert!(said.contains("E2501"), "the included normal file must stay normal:\n{said}");
    assert!(said.contains("helper.snd"), "the refusal must name the file that broke the rule:\n{said}");
}

#[test]
fn the_declaration_after_any_item_is_refused() {
    let said = refused_alone(
        "late",
        "fn main() -> i64 {\n    0\n}\nunsafe\nfn g() -> i64 {\n    syscall(39)\n}\n",
    );
    assert!(said.contains("E2504"), "a late declaration must be refused with E2504:\n{said}");
    assert!(said.contains("first"), "the refusal must say where it goes:\n{said}");
}

#[test]
fn the_declaration_after_an_include_is_refused() {
    let dir = case_dir("late-include");
    write(&dir, "a.snd", "pub fn one() -> i64 { 1 }\n");
    let said = refuse(&write(
        &dir,
        "prog.snd",
        "include \"a.snd\"\nunsafe\nfn main() -> i64 {\n    syscall(39)\n}\n",
    ));
    assert!(said.contains("E2504"), "a declaration after an include must be refused:\n{said}");
}

#[test]
fn a_fork_block_in_a_normal_file_compiles() {
    // The fork lowering keeps the captured descriptors in a local array. What it writes there must
    // be typed code, or every normal file with a capturing fork would be refused for code its
    // author never wrote.
    accepted_alone(
        "fork",
        "fn main() -> i64 {\n    let out = fd_from_int(1)\n    let child = fork(out) {\n        write(out, \"C\")\n    }\n    wait(child)\n}\n",
    );
}

#[test]
fn a_file_that_drops_its_declaration_is_checked_again_and_not_served_from_the_cache() {
    let dir = case_dir("cache");
    let entry = write(&dir, "prog.snd", "unsafe\nfn main() -> i64 {\n    unsafe { syscall(39) }\n    0\n}\n");
    accept(&entry);
    // The same text without the declaration: the spliced source is identical, so a cache keyed on
    // it alone would hand back the binary built while the file was unsafe.
    write(&dir, "prog.snd", "\nfn main() -> i64 {\n    unsafe { syscall(39) }\n    0\n}\n");
    let said = refuse(&entry);
    assert!(said.contains("E2517"), "the undeclared file must be refused:\n{said}");
}

#[test]
fn a_global_initializer_follows_the_rule_of_its_file() {
    let said = refused_alone(
        "global",
        "struct P { x: i64 }\nlet g: *P = ptr_from_int(4096)\nfn main() -> i64 { 0 }\n",
    );
    assert!(said.contains("E2503"), "a global in a normal file must be refused:\n{said}");
    accepted_alone(
        "global-unsafe",
        "unsafe\nstruct P { x: i64 }\nlet g: *P = ptr_from_int(4096)\nfn main() -> i64 { 0 }\n",
    );
}

#[test]
fn the_declaration_shares_its_line_with_nothing() {
    // On one line with code, it would not be the line the resolver takes out of the file, and would
    // reach the parser as a declaration of everything spliced after it.
    let dir = case_dir("same-line");
    write(&dir, "tail.snd", "pub fn raw() -> i64 {\n    syscall(39)\n}\n");
    let said = refuse(&write(
        &dir,
        "prog.snd",
        "unsafe; fn first() -> i64 { 0 }\ninclude \"tail.snd\"\nfn main() -> i64 { raw() }\n",
    ));
    assert!(said.contains("E2504"), "a declaration sharing its line must be refused:\n{said}");
}

#[test]
fn a_replicated_program_takes_its_buffers_as_byte_views() {
    // The runtime's `rep_buf` hands out a raw address; a normal file cannot turn that into a view.
    // `rep_bytes` gives the same replicated memory as a `u8[]`, so a replicated program indexes
    // its buffers instead of poking them.
    let dir = case_dir("replicated-bytes");
    let entry = write(
        &dir,
        "prog.snd",
        "fn main() -> i64 {\n    let l = rep_listen(9300)\n    let out: u8[] = rep_bytes(16)\n    let c = rep_accept(l)\n    if out.len > 1 {\n        out[0] = 79\n        out[1] = 10\n    }\n    rep_write(c, out, 2)\n    rep_close(c)\n    0\n}\n",
    );
    let out_bin = entry.with_extension("bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .arg("--replicas=127.0.0.1:7501,127.0.0.1:7502,127.0.0.1:7503")
        .arg("-o")
        .arg(&out_bin)
        .output()
        .expect("sondc must be runnable");
    let _ = std::fs::remove_file(&out_bin);
    assert!(
        out.status.success(),
        "a replicated program using rep_bytes must compile:\n{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
}

// ---- RFC-0025 section 6: file AND block ----------------------------------------------------

#[test]
fn in_an_unsafe_file_a_raw_operation_outside_a_block_is_refused_naming_every_line() {
    let said = refused_alone(
        "outside-block",
        "unsafe\nfn main() -> i64 {\n    let a = syscall(39)\n    unsafe { syscall(39) }\n    let b = syscall(39)\n    a + b\n}\n",
    );
    assert!(said.contains("E2515"), "a raw operation outside a block must be refused with E2515:\n{said}");
    assert!(said.contains("line 3") && said.contains("line 5"), "every offending line is named:\n{said}");
    assert!(!said.contains("line 4"), "the line inside the block is fine:\n{said}");
    assert!(said.contains("`main`") && said.contains("unsafe {"), "names the function and the fix:\n{said}");
}

#[test]
fn every_kind_of_raw_operation_needs_the_block() {
    for (case, stmt) in [
        ("deref", "let x = *(s.utf8 as *u8)"),
        ("arith", "let y = s.utf8 + 1"),
        ("ptr-from-int", "let q: u8[] = ptr_from_int(4096, 8)"),
        ("asm", "asm(\"nop\")"),
    ] {
        let src = format!("unsafe\nfn f(s: string) -> i64 {{\n    {stmt}\n    0\n}}\nfn main() -> i64 {{\n    f(\"ab\")\n}}\n");
        let said = refused_alone(case, &src);
        assert!(said.contains("E2515") && said.contains("line 3"), "`{case}` outside a block:\n{said}");
    }
}

#[test]
fn a_statement_block_is_a_scope_and_its_tail_is_the_value_of_the_function() {
    // The value reaches the code after the block through a variable declared before it; the
    // block that ends a function, with names of its own or without, is still its value.
    let src = "unsafe\n\
fn pid() -> i64 {\n    unsafe { syscall(39) }\n}\n\
fn pid_plus(k: i64) -> i64 {\n    unsafe {\n        let p = syscall(39)\n        p + k\n    }\n}\n\
fn main() -> i64 {\n\
    let mut p = 0\n\
    unsafe {\n\
        let t = syscall(39)\n\
        p = t\n\
    }\n\
    if p == pid() && pid_plus(3) - 3 == p { return 7 }\n\
    1\n\
}\n";
    assert_eq!(exit_code("block-value", src), 7, "the assignment outlives the block, and the tail is returned");
}

#[test]
fn a_name_bound_in_a_statement_block_is_not_seen_after_it() {
    for (case, src) in [
        (
            "stmt-scope",
            "unsafe\nfn main() -> i64 {\n    unsafe {\n        let inner = syscall(39)\n    }\n    inner\n}\n",
        ),
        (
            "stmt-scope-one-line",
            "unsafe\nfn main() -> i64 {\n    unsafe { let inner = syscall(39) }\n    inner - 1\n}\n",
        ),
        (
            "stmt-scope-in-loop",
            "unsafe\nfn main() -> i64 {\n    let mut n = 0\n    for n < 3 {\n        unsafe { let inner = syscall(39) * 0 + 1 }\n        n = n + inner\n    }\n    n\n}\n",
        ),
        (
            "stmt-scope-in-branch",
            "unsafe\nfn main() -> i64 {\n    let c = 1\n    if c == 1 {\n        unsafe {\n            let inner = syscall(39)\n            asm(\"nop\")\n        }\n        return inner\n    }\n    0\n}\n",
        ),
    ] {
        let said = refused_alone(case, src);
        assert!(said.contains("inner"), "`{case}`: a name bound inside a statement block is not seen after it:\n{said}");
    }
}

#[test]
fn a_name_bound_in_a_statement_block_does_not_touch_the_same_name_outside() {
    let src = "unsafe\n\
fn main() -> i64 {\n\
    let a = 5\n\
    let mut seen = 0\n\
    unsafe {\n\
        let a = syscall(39) * 0 + 1\n\
        seen = a\n\
    }\n\
    a + seen\n\
}\n";
    assert_eq!(exit_code("stmt-shadow", src), 6, "the outer `a` keeps 5, the block saw its own 1");
}

#[test]
fn a_statement_block_runs_once_in_order_and_its_effects_persist() {
    // Assignments to outer variables, an early return and a `break`
    // written in a block all act on the code around it, as they did before the block was a scope.
    let src = "unsafe\n\
fn first_over(limit: i64) -> i64 {\n\
    let mut i = 0\n\
    for i < 100 {\n\
        unsafe {\n\
            let v = syscall(39) * 0 + i\n\
            if v > limit { return v }\n\
        }\n\
        i = i + 1\n\
    }\n\
    0\n\
}\n\
fn main() -> i64 {\n\
    let mut n = 1\n\
    let mut k = 0\n\
    for k < 10 {\n\
        unsafe {\n\
            let step = syscall(39) * 0 + 1\n\
            n = n * 2 + step - 1\n\
            if n >= 8 { break }\n\
        }\n\
        k = k + 1\n\
    }\n\
    if n == 8 && k == 2 && first_over(4) == 5 { return 7 }\n\
    1\n\
}\n";
    assert_eq!(exit_code("stmt-effects", src), 7, "the block's effects reach the code after it");
}

#[test]
fn a_typed_name_takes_its_value_from_a_block_of_one_expression() {
    // The way a name outlives a block: bind it to the block's value. A block of one expression
    // binds nothing, so a slice takes it as it would take the expression itself.
    let src = "unsafe\n\
fn main() -> i64 {\n\
    let s: string = \"AB\"\n\
    let v: u8[] = unsafe { ptr_from_int(s.utf8, 2) }\n\
    if v.len == 2 && v[0] == 65 && v[1] == 66 { return 7 }\n\
    1\n\
}\n";
    assert_eq!(exit_code("value-typed", src), 7, "a slice bound to a block's value");
}

#[test]
fn a_block_in_a_normal_file_is_refused() {
    let said = refused_alone("block-normal", "fn main() -> i64 {\n    unsafe { syscall(39) }\n    0\n}\n");
    assert!(said.contains("E2517"), "a block needs the file declaration:\n{said}");
    assert!(said.contains("first item"), "the refusal says where the declaration goes:\n{said}");
}

#[test]
fn a_block_holds_at_most_twenty_lines() {
    let body = |n: usize| {
        let mut b = String::from("unsafe\nfn main() -> i64 {\n    let mut t = 0\n    unsafe {\n");
        for _ in 0..n {
            b.push_str("        t = t + syscall(39)\n");
        }
        b.push_str("    }\n    t - t\n}\n");
        b
    };
    accepted_alone("twenty", &body(20));
    let said = refused_alone("twenty-one", &body(21));
    assert!(said.contains("E2516"), "a 21-line block must be refused with E2516:\n{said}");
    assert!(said.contains("21") && said.contains("20"), "the refusal gives the count and the limit:\n{said}");
}

#[test]
fn unsafe_fn_is_refused_and_points_at_the_block_form() {
    for (case, src) in [
        ("unsafe-fn", "unsafe\nunsafe fn raw() -> i64 {\n    syscall(39)\n}\nfn main() -> i64 { 0 }\n"),
        ("pub-unsafe-fn", "unsafe\npub unsafe fn raw() -> i64 {\n    syscall(39)\n}\nfn main() -> i64 { 0 }\n"),
        ("unsafe-fn-normal-file", "unsafe fn raw() -> i64 {\n    syscall(39)\n}\nfn main() -> i64 { 0 }\n"),
    ] {
        let said = refused_alone(case, src);
        assert!(said.contains("E2518"), "`{case}` must be refused with E2518:\n{said}");
        assert!(said.contains("unsafe { .. }"), "the refusal shows the block form:\n{said}");
    }
}

#[test]
fn a_lambda_written_in_a_block_may_use_raw_operations_there() {
    accepted_alone(
        "lambda-in-block",
        "unsafe\nfn main() -> i64 {\n    let mut p = 1\n    unsafe {\n        let f = fn() -> i64 { syscall(39) }\n        p = f()\n    }\n    p - p\n}\n",
    );
}

#[test]
fn a_block_at_the_end_of_a_function_that_names_a_lambda_keeps_its_own_line() {
    // The lambda pass drops the `let` that names a lambda; the tail after it must keep its line,
    // or its raw operation would be reported on the line of the statement before it.
    accepted_alone(
        "tail-after-lambda",
        "unsafe\nfn main() -> i64 {\n    let one = fn() -> i64 { 1 }\n    let a = one()\n    if a > 5 { return 1 }\n    unsafe { syscall(39) * 0 + a - 1 }\n}\n",
    );
}

#[test]
fn a_block_that_ends_a_function_after_a_buffer_keeps_its_own_line() {
    // The passes that rebuild a block (struct returns, slice temps, forks) keep the tail's line,
    // so a raw operation in a trailing block is judged on the block's line.
    accepted_alone(
        "tail-after-buffer",
        "unsafe\nfn wait_for(pid: i64) -> i64 {\n    let st: i64[1]\n    unsafe { syscall(61, pid, st, 1, 0) }\n}\nfn main() -> i64 {\n    wait_for(0 - 1) * 0\n}\n",
    );
}

// ---- an `unsafe { .. }` block where a value is expected -------------------------------------

/// Compiles and runs `src` as a program of its own; returns its exit code.
fn exit_code(case: &str, src: &str) -> i32 {
    let dir = case_dir(case);
    let entry = write(&dir, "prog.snd", src);
    let bin = dir.join("prog.bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc")).arg(&entry).arg("-o").arg(&bin).output().unwrap();
    assert!(
        out.status.success(),
        "`{case}` must compile, but sondc refused it:\n{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    Command::new(&bin).status().unwrap().code().expect("the program must exit normally")
}

#[test]
fn a_block_is_a_value_in_a_let_an_assignment_a_return_an_argument_and_a_branch() {
    let src = "unsafe\n\
fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\
fn first(s: string) -> i64 {\n    return unsafe { *(s.utf8 as *u8) }\n}\n\
fn main() -> i64 {\n\
    let s: string = \"AB\"\n\
    let a = unsafe { *(s.utf8 as *u8) }\n\
    let mut b = 0\n\
    b = unsafe { *((s.utf8 + 1) as *u8) }\n\
    let c = add(unsafe { *(s.utf8 as *u8) }, 1)\n\
    let d = unsafe {\n\
        let x = *((s.utf8 + 1) as *u8)\n\
        let y = unsafe { *(s.utf8 as *u8) }\n\
        let mut z = 0\n\
        unsafe { z = *(s.utf8 as *u8) }\n\
        x - y + z - z\n\
    }\n\
    let e = if a == 65 { unsafe { *((s.utf8 + 1) as *u8) } } else { unsafe { *(s.utf8 as *u8) } }\n\
    let f = if unsafe { *(s.utf8 as *u8) } == 65 { 1 } else { 0 }\n\
    let g = add(unsafe { add(unsafe { *(s.utf8 as *u8) }, 0) }, unsafe { 1 })\n\
    if a == 65 && b == 66 && c == 66 && d == 1 && e == 66 && f == 1 && g == 66 && first(s) == 65 { return 7 }\n\
    1\n\
}\n";
    assert_eq!(exit_code("value-positions", src), 7, "every position takes the value of the block's tail");
}

#[test]
fn a_value_block_runs_once_and_in_order() {
    // The statements before the tail run exactly once, after what is written before the block
    // and before what is written after it.
    let src = "unsafe\n\
fn main() -> i64 {\n\
    let mut n = 1\n\
    let v = n * 10 + unsafe {\n\
        n = n + 1\n\
        n\n\
    } + n * 100\n\
    v - 212\n\
}\n";
    assert_eq!(exit_code("value-once", src), 0, "1 * 10 + 2 + 2 * 100, each part once and in order");
}

#[test]
fn the_names_bound_in_a_value_block_stay_inside_it() {
    let said = refused_alone(
        "value-scope",
        "unsafe\nfn main() -> i64 {\n    let v = unsafe {\n        let inner = syscall(39)\n        inner\n    }\n    inner - v\n}\n",
    );
    assert!(said.contains("inner"), "a name bound inside a value block is not seen after it:\n{said}");
}

#[test]
fn a_name_bound_in_a_value_block_does_not_touch_the_same_name_outside() {
    let src = "unsafe\n\
fn main() -> i64 {\n\
    let a = 5\n\
    let v = unsafe {\n\
        let a = syscall(39) * 0 + 1\n\
        a\n\
    }\n\
    a + v\n\
}\n";
    assert_eq!(exit_code("value-shadow", src), 6, "the outer `a` keeps 5, the block yields 1");
}

#[test]
fn a_value_block_carries_a_float() {
    let src = "unsafe\nfn main() -> i64 {\n    let f = unsafe { 1.5 + 2.0 + (syscall(39) * 0) as f64 }\n    (f * 2.0) as i64\n}\n";
    assert_eq!(exit_code("value-float", src), 7, "a float tail stays a float");
}

#[test]
fn a_raw_operation_beside_a_value_block_is_still_refused() {
    let said = refused_alone(
        "value-outside",
        "unsafe\nfn add(a: i64, b: i64) -> i64 { a + b }\nfn main() -> i64 {\n    let a = add(syscall(39), 0)\n    let b = add(unsafe { syscall(39) }, 0)\n    let c = unsafe {\n        syscall(39)\n    }\n    let d = 1 + syscall(39)\n    a + b + c + d\n}\n",
    );
    assert!(said.contains("E2515"), "a raw operation outside every block is refused:\n{said}");
    assert!(said.contains("line 4") && said.contains("line 9"), "every offending line is named:\n{said}");
    for inside in ["line 5", "line 6", "line 7", "line 8"] {
        assert!(!said.contains(inside), "the value blocks count as blocks ({inside}):\n{said}");
    }
}

#[test]
fn a_value_block_holds_at_most_twenty_lines() {
    let body = |n: usize| {
        let mut b = String::from("unsafe\nfn main() -> i64 {\n    let t = unsafe {\n        let mut u = 0\n");
        for _ in 0..n - 2 {
            b.push_str("        u = u + syscall(39)\n");
        }
        b.push_str("        u\n    }\n    t - t\n}\n");
        b
    };
    accepted_alone("value-twenty", &body(20));
    let said = refused_alone("value-twenty-one", &body(21));
    assert!(said.contains("E2516"), "a 21-line value block must be refused with E2516:\n{said}");
    assert!(said.contains("21") && said.contains("20"), "the refusal gives the count and the limit:\n{said}");
}

#[test]
fn a_value_block_in_a_normal_file_is_refused() {
    for (case, src) in [
        ("value-normal-let", "fn main() -> i64 {\n    let p = unsafe { syscall(39) }\n    p - p\n}\n"),
        ("value-normal-arg", "fn id(x: i64) -> i64 { x }\nfn main() -> i64 {\n    id(unsafe { 0 })\n}\n"),
    ] {
        let said = refused_alone(case, src);
        assert!(said.contains("E2517"), "`{case}`: a block needs the file declaration:\n{said}");
    }
}

#[test]
fn a_linear_value_is_counted_through_a_value_block() {
    let base = "unsafe\nlinear type Ticket\nfn close_fd(t: Ticket) -> i64 { t }\nfn main() -> i64 {\n    let t: Ticket = unsafe { syscall(39) * 0 + 40 }\n    let r = unsafe { close_fd(t) + 2 }\n";
    assert_eq!(exit_code("value-linear", &format!("{base}    r\n}}\n")), 42, "consumed once, inside the block");
    let said = refused_alone("value-linear-twice", &format!("{base}    close_fd(t)\n    r\n}}\n"));
    assert!(said.contains("`t`"), "a second use after the block is refused:\n{said}");
    let said = refused_alone(
        "value-linear-leak",
        "unsafe\nlinear type Ticket\nfn close_fd(t: Ticket) -> i64 { t }\nfn main() -> i64 {\n    let r = unsafe {\n        let u: Ticket = 5\n        1\n    }\n    r\n}\n",
    );
    assert!(said.contains("`u`"), "a linear value bound in the block and never consumed is refused:\n{said}");
}

#[test]
fn the_prover_sees_the_value_of_a_block() {
    let f = |post: &str| {
        format!(
            "unsafe\nfn inc(x: i64) -> (r: i64) requires {{ x >= 0 && x < 1000 }} ensures {{ {post} }} {{\n    let y = unsafe {{\n        let k = x\n        k + 1\n    }}\n    y\n}}\nfn main() -> i64 {{\n    inc(41) - 42\n}}\n"
        )
    };
    assert_eq!(exit_code("value-proved", &f("r == x + 1")), 0);
    let said = refused_alone("value-unproved", &f("r == x + 2"));
    assert!(said.contains("inc"), "a postcondition the block's value breaks is refused:\n{said}");
}

/// The value blocks compiled for x86-64 and for AArch64 give the same answers. Needs
/// SONDC_AARCH64_CC and SONDC_AARCH64_RUN; without them only x86-64 runs, unless
/// `SOND_REQUIRE_AARCH64=1`, where a missing tool is a failure.
#[test]
fn value_blocks_give_the_same_answers_on_both_architectures() {
    let lib = "unsafe\n\
fn add(a: i64, b: i64) -> i64 { a + b }\n\
pub fn ub_let(x: i64, y: i64) -> i64 {\n\
    let s: string = \"ABCDEFGH\"\n\
    let a = unsafe { *((s.utf8 + (x & 7)) as *u8) }\n\
    a + y\n\
}\n\
pub fn ub_nested(x: i64, y: i64) -> i64 {\n\
    let v = unsafe {\n\
        let p = unsafe { x * 2 }\n\
        let q = add(unsafe { y + 1 }, p)\n\
        q - 1\n\
    }\n\
    if v > 100 { return unsafe { v - 100 } }\n\
    let w = if x > y { unsafe { x - y } } else { unsafe { y - x } }\n\
    let mut z = 0\n\
    z = unsafe { w * 3 }\n\
    v + z\n\
}\n\
pub fn ub_float(x: i64, y: i64) -> i64 {\n\
    let f = unsafe { 2.5 * (x as f64) }\n\
    (f + 0.5) as i64 + y\n\
}\n";
    let host = "#include <stdio.h>\n\
long long ub_let(long long, long long), ub_nested(long long, long long), ub_float(long long, long long);\n\
int main(void) {\n\
  long long n[] = {0, 1, 2, 3, 7, 9, 40, 60};\n\
  for (int i = 0; i < 8; i++) for (int j = 0; j < 8; j++)\n\
    printf(\"%lld %lld %lld\\n\", ub_let(n[i], n[j]), ub_nested(n[i], n[j]), ub_float(n[i], n[j]));\n\
  return 0;\n\
}\n";
    let want: String = {
        let n = [0i64, 1, 2, 3, 7, 9, 40, 60];
        let mut s = String::new();
        for &x in &n {
            for &y in &n {
                let l = b"ABCDEFGH"[(x & 7) as usize] as i64 + y;
                let v = (y + 1) + x * 2 - 1;
                let nested = if v > 100 { v - 100 } else { v + (x - y).abs() * 3 };
                let fl = (2.5 * x as f64 + 0.5) as i64 + y;
                s.push_str(&format!("{l} {nested} {fl}\n"));
            }
        }
        s
    };
    let dir = case_dir("value-parity");
    write(&dir, "lib.snd", lib);
    write(&dir, "host.c", host);
    let ok = |c: &mut Command| {
        let r = c.output().unwrap_or_else(|e| panic!("{c:?}: {e}"));
        assert!(r.status.success(), "{c:?}: {}{}", String::from_utf8_lossy(&r.stderr), String::from_utf8_lossy(&r.stdout));
        String::from_utf8(r.stdout).unwrap()
    };
    ok(Command::new(env!("CARGO_BIN_EXE_sondc")).current_dir(&dir).args(["lib.snd", "--object", "-o", "x86.o"]));
    ok(Command::new("cc").current_dir(&dir).args(["host.c", "x86.o", "-o", "x86"]));
    assert_eq!(ok(&mut Command::new(dir.join("x86"))), want, "x86-64");
    let tool = |var: &str| {
        let v = std::env::var(var).ok().filter(|v| !v.is_empty());
        if v.is_none() && std::env::var("SOND_REQUIRE_AARCH64").is_ok_and(|r| r == "1") {
            panic!("{var} is not set and SOND_REQUIRE_AARCH64=1");
        }
        v
    };
    let (Some(cc), Some(qemu)) = (tool("SONDC_AARCH64_CC"), tool("SONDC_AARCH64_RUN")) else { return };
    ok(Command::new(env!("CARGO_BIN_EXE_sondc"))
        .current_dir(&dir)
        .env("SONDC_AARCH64_CC", &cc)
        .args(["lib.snd", "--object", "--target", "aarch64", "-o", "arm.o"]));
    ok(Command::new(&cc).current_dir(&dir).args(["-static", "host.c", "arm.o", "-o", "arm"]));
    assert_eq!(ok(Command::new(&qemu).arg(dir.join("arm"))), want, "AArch64");
}

#[test]
fn a_lambda_written_in_a_value_block_is_lifted_once() {
    let src = "unsafe\nfn main() -> i64 {\n    let p = unsafe {\n        let f = fn() -> i64 { syscall(39) }\n        f() - f()\n    }\n    p + 3\n}\n";
    assert_eq!(exit_code("value-lambda", src), 3, "the lambda in the block runs like any other");
}

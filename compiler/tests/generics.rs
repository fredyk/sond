// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! RFC-0029: generics are monomorphized: one concrete copy per set of type arguments.


use std::path::{Path, PathBuf};
use std::process::Command;

fn case_dir(case: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("generics-{}-{}", std::process::id(), case));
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

/// Compiles `src`, runs it and returns its exit status.
fn exit_of(case: &str, src: &str) -> i32 {
    let dir = case_dir(case);
    let entry = write(&dir, "prog.snd", src);
    let bin = dir.join("prog.bin");
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&entry)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("sondc must be runnable");
    assert!(
        out.status.success(),
        "`{case}` must compile, but sondc said:\n{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    Command::new(&bin).status().expect("the program must run").code().expect("an exit code")
}


#[test]
fn a_generic_function_is_inferred_from_its_arguments() {
    let src = "fn first<T>(a: T, b: T) -> T {\n    a\n}\nfn main() -> i64 {\n    first(42, 7)\n}\n";
    assert_eq!(exit_of("infer", src), 42);
}

#[test]
fn the_type_arguments_can_be_written() {
    let src = "fn pick<T>(a: T, b: T) -> T {\n    b\n}\nfn main() -> i64 {\n    pick<i64>(7, 42)\n}\n";
    assert_eq!(exit_of("explicit", src), 42);
}

#[test]
fn two_instantiations_of_one_function_coexist() {
    let src = "fn same<T>(a: T) -> T {\n    a\n}\nfn main() -> i64 {\n    let x: u8 = 40\n    let y: i64 = 2\n    same(x) + same(y)\n}\n";
    assert_eq!(exit_of("two", src), 42);
}

#[test]
fn a_generic_struct_has_one_copy_per_argument() {
    let src = "struct Pair<T> {\n    a: T,\n    b: T\n}\nfn sum(p: Pair<i64>) -> i64 {\n    p.a + p.b\n}\nfn main() -> i64 {\n    let p: Pair<i64> = Pair { a: 40, b: 2 }\n    sum(p)\n}\n";
    assert_eq!(exit_of("struct", src), 42);
}

#[test]
fn a_constraint_that_the_argument_breaks_is_refused() {
    let said = refused_alone(
        "bound",
        "fn bigger<T>(a: T, b: T) -> T where T: Number {\n    a\n}\nfn main() -> i64 {\n    let s: string = \"x\"\n    bigger(s, s)\n    0\n}\n",
    );
    assert!(said.contains("E2902"), "{said}");
}

#[test]
fn a_type_argument_nothing_determines_is_refused() {
    let said = refused_alone(
        "uninferable",
        "fn make<T>() -> i64 {\n    0\n}\nfn main() -> i64 {\n    make()\n}\n",
    );
    assert!(said.contains("E2901"), "{said}");
}

#[test]
fn a_wrong_number_of_type_arguments_is_refused() {
    let said = refused_alone(
        "arity",
        "fn id<T>(a: T) -> T {\n    a\n}\nfn main() -> i64 {\n    id<i64, i64>(1)\n}\n",
    );
    assert!(said.contains("E2904"), "{said}");
}

#[test]
fn a_generic_enum_has_one_copy_per_type_and_its_constructors_take_the_type_from_context() {
    let src = "enum Option<T> { Some(T), None }\n\
        fn first_positive(a: i64, b: i64) -> Option<i64> {\n    if a > 0 { Some(a) } else if b > 0 { Some(b) } else { None }\n}\n\
        fn flag(x: bool) -> Option<bool> {\n    if x { Some(x) } else { None }\n}\n\
        fn main() -> i64 {\n    let r = first_positive(0 - 1, 7)\n    let f = flag(true)\n    let n: i64 = match r { Some(v) => v, None => 0 }\n    let m: i64 = match f { Some(b) => 100, None => 0 }\n    n + m\n}\n";
    assert_eq!(exit_of("generic-enum", src), 107);
}

#[test]
fn a_variant_with_nothing_to_take_its_type_from_is_refused() {
    let dir = case_dir("generic-enum-untyped");
    let p = write(&dir, "u.snd", "enum Option<T> { Some(T), None }\nfn main() -> i64 {\n    let x = None\n    0\n}\n");
    let said = refuse(&p);
    assert!(said.contains("E2906"), "{said}");
}

#[test]
fn a_generic_impl_makes_its_methods_for_each_instance_of_the_struct() {
    let src = "struct Cell<T> { value: T, set: i64 }\n\
        impl<T> Cell<T> {\n    fn get(self: Cell<T>) -> T {\n        self.value\n    }\n    fn is_set(self: Cell<T>) -> i64 {\n        self.set\n    }\n}\n\
        fn main() -> i64 {\n    let a: Cell<i64> = Cell { value: 40, set: 1 }\n    let b: Cell<bool> = Cell { value: true, set: 1 }\n    let flag = b.get()\n    if flag { a.get() + a.is_set() + b.is_set() } else { 0 }\n}\n";
    assert_eq!(exit_of("generic-impl", src), 42);
}

#[test]
fn size_of_gives_the_bytes_of_an_element_of_the_type_argument() {
    let src = "fn width<T>() -> i64 {\n    size_of<T>()\n}\nfn main() -> i64 {\n    width<u8>() * 100 + width<i32>() * 10 + width<i64>()\n}\n";
    assert_eq!(exit_of("size-of", src), (100 + 40 + 8) % 256);
}

#[test]
fn a_pointer_argument_infers_the_type_of_a_by_value_struct_parameter() {
    // A `*Box<i64>` is accepted wherever a `Box<T>` is read, so `T` comes from the pointee.
    let src = "struct Box<T> { v: T }\nfn unbox<T>(b: Box<T>) -> T {\n    b.v\n}\nfn main() -> i64 {\n    let p: *Box<i64> = heap_alloc(8) as *Box<i64>\n    p.v = 9\n    unbox(p)\n}\n";
    let src = format!("include \"{}/../lib/x86_64/linux/heap.snd\"\n{src}", env!("CARGO_MANIFEST_DIR"));
    assert_eq!(exit_of("ptr-arg-by-value-param", &src), 9);
}

#[test]
fn a_struct_value_argument_infers_the_type_of_a_pointer_parameter() {
    let src = "struct Box<T> { v: T }\nfn set<T>(b: *Box<T>, x: T) {\n    b.v = x\n}\nfn main() -> i64 {\n    let b: Box<i64>\n    set(b, 4)\n    b.v\n}\n";
    assert_eq!(exit_of("value-arg-ptr-param", src), 4);
}

// ── E2903: the body may use only what the constraints of its type parameters grant ──────────────

#[test]
fn an_operator_the_constraint_does_not_grant_is_refused_at_the_definition() {
    // No call instantiates `bigger`: the body is checked against `Equatable` all the same.
    let said = refused_alone(
        "e2903-compare",
        "fn bigger<T>(a: T, b: T) -> T where T: Equatable {\n    if a > b { a } else { b }\n}\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("E2903"), "{said}");
    assert!(said.contains("Equatable") && said.contains('>'), "the error names the constraint and the operation: {said}");
    assert!(said.contains("Ordered"), "the error names the constraint that would grant it: {said}");
}

#[test]
fn a_bare_type_parameter_may_only_be_moved() {
    let said = refused_alone(
        "e2903-bare",
        "fn sum2<T>(a: T, b: T) -> T {\n    a + b\n}\nfn main() -> i64 {\n    sum2(40, 2)\n}\n",
    );
    assert!(said.contains("E2903"), "{said}");
    assert!(said.contains("`T`"), "{said}");
}

#[test]
fn what_the_constraint_grants_compiles_and_runs() {
    let src = "fn big<T: Ordered>(a: T, b: T) -> T {\n    if a > b { a } else { b }\n}\n\
        fn add<T>(a: T, b: T) -> T where T: Number {\n    let s = a + b\n    s * 1\n}\n\
        fn low<T: Integer>(a: T) -> i64 {\n    (a & 255) as i64\n}\n\
        fn main() -> i64 {\n    big(3, 40) + add(1, 0) + low(257)\n}\n";
    assert_eq!(exit_of("e2903-granted", src), 42);
}

#[test]
fn bitwise_operators_need_integer_and_not_number() {
    let said = refused_alone(
        "e2903-bitwise",
        "fn mask<T: Number>(a: T) -> T {\n    a & 255\n}\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("E2903") && said.contains("Integer"), "{said}");
}

#[test]
fn calling_a_generic_that_needs_more_than_the_caller_has_is_refused() {
    let said = refused_alone(
        "e2903-callee",
        "fn big<T: Ordered>(a: T, b: T) -> T {\n    if a > b { a } else { b }\n}\n\
         fn twice<T: Equatable>(a: T) -> T {\n    big(a, a)\n}\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("E2903") && said.contains("big") && said.contains("Ordered"), "{said}");
}

#[test]
fn a_field_of_a_type_parameter_is_refused() {
    let said = refused_alone(
        "e2903-field",
        "fn get_x<T>(p: T) -> i64 {\n    p.x\n}\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("E2903") && said.contains("`x`"), "{said}");
}

#[test]
fn a_type_parameter_passed_where_a_concrete_number_goes_is_refused() {
    let said = refused_alone(
        "e2903-concrete-param",
        "fn twice(n: i64) -> i64 {\n    n * 2\n}\nfn apply<T>(a: T) -> i64 {\n    twice(a)\n}\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("E2903") && said.contains("i64"), "{said}");
}

#[test]
fn a_generic_impl_uses_the_constraints_of_its_own_parameters() {
    let src = "struct Cell<T> { value: T }\n\
        impl<T: Number> Cell<T> {\n    fn bumped(self: Cell<T>) -> T {\n        self.value + 1\n    }\n}\n\
        fn main() -> i64 {\n    let a: Cell<i64> = Cell { value: 41 }\n    a.bumped()\n}\n";
    assert_eq!(exit_of("e2903-impl-granted", src), 42);
    let said = refused_alone(
        "e2903-impl-bare",
        "struct Cell<T> { value: T }\nimpl<T> Cell<T> {\n    fn bumped(self: Cell<T>) -> T {\n        self.value + 1\n    }\n}\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("E2903"), "{said}");
}

#[test]
fn an_element_read_from_a_generic_container_keeps_its_constraint() {
    // `ks[i]` is a `K` read through the struct's field: `==` needs `Equatable`.
    let said = refused_alone(
        "e2903-element",
        "struct Bag<K> { ks: K[] }\nfn has<K>(b: Bag<K>, k: K) -> i64 {\n    let ks = b.ks\n    if ks.len > 0 && ks[0] == k { 1 } else { 0 }\n}\nfn main() -> i64 {\n    0\n}\n",
    );
    assert!(said.contains("E2903") && said.contains("=="), "{said}");
}

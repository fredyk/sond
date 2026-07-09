// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Which files does a coverage gate actually read, and which files does no gate read at all.
//!
//! Sond's promise is that code cannot be shipped untested. A module that no entry measures slips
//! out from under that promise without anything going red: `sond test` passes on every file it is
//! pointed at, and nobody points it at the module. In one measured set of Sond projects, 58 of
//! 174 files were in nobody's denominator.
//!
//! So the toolchain has to be able to answer both halves: what an entry answers for
//! (`sondc --cov-files`), and what a tree leaves unclaimed (`sond test <dir>`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Runs a binary this test just copied into place, waiting out the window in which the kernel
/// still sees a writer on it.
///
/// `std::fs::copy` closes its descriptor before returning, but the other tests in this file are
/// spawning processes on other threads at the same time, and a fork in that window inherits the
/// descriptor: until that child execs, `exec` on the new file is refused with ETXTBSY. That is a
/// fact about the copy, never about what is being tested, so it is waited out rather than
/// reported. `sond` itself does the same when it launches a gate it has just written.
fn run_with_retries(cmd: &mut Command) -> std::process::Output {
    for _ in 0..50 {
        match cmd.output() {
            Err(e) if e.raw_os_error() == Some(26) => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            other => return other.expect("sond runs"),
        }
    }
    panic!("the copied `sond` was still busy after five seconds");
}

fn scratch(name: &str) -> sondc::scratch::Scratch {
    sondc::scratch::Scratch::new(&format!("sond-cov-{name}"))
}

fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

/// `sondc --entry-info <file>` as the tools see it: how many tests the file declares, and which
/// files its gate answers for.
fn entry_info(file: &Path) -> (usize, Vec<String>) {
    let out = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg("--entry-info")
        .arg(file)
        .output()
        .expect("sondc runs");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let tests = text
        .lines()
        .find_map(|l| l.strip_prefix("tests: "))
        .and_then(|n| n.parse().ok())
        .expect("the count is always printed");
    let covers = text
        .lines()
        .filter_map(|l| l.strip_prefix("covers: "))
        .filter_map(|l| l.rsplit('/').next())
        .map(str::to_string)
        .collect();
    (tests, covers)
}

#[test]
fn entry_info_names_the_files_the_gate_will_read() {
    let base = scratch("files");
    write(&base.join("engine.snd"), "fn start() -> i64 { 1 }\n");
    write(&base.join("brakes.snd"), "fn apply_brakes() -> i64 { 2 }\n");
    write(&base.join("brakes_test.snd"), "include \"brakes.snd\"\ntest \"t\" { }\n");
    write(
        &base.join("main.snd"),
        "include \"engine.snd\"\ninclude \"brakes.snd\"\nfn own() -> i64 { start() }\ntest \"t\" { }\n",
    );

    let (tests, names) = entry_info(&base.join("main.snd"));
    assert_eq!(tests, 1, "the entry declares one test");
    assert!(names.contains(&"main.snd".to_string()), "it answers for itself: {names:?}");
    assert!(names.contains(&"engine.snd".to_string()), "and for what nobody else measures");
    assert!(
        !names.contains(&"brakes.snd".to_string()),
        "not for a module that has its own test file: {names:?}"
    );

    // A plain module is not an entry, and says so with a count of zero rather than by failing.
    let (tests, _) = entry_info(&base.join("engine.snd"));
    assert_eq!(tests, 0, "a module with no test blocks declares none");
}

/// `sond test <dir>`: run every gate in the tree, and report what no gate reads.
fn sond_test_dir(dir: &Path) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_sond"))
        .arg("test")
        .arg(dir)
        .output()
        .expect("sond runs");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

/// A tree needs a lib/ of its own so `include "x86_64/linux/testing.snd"` resolves by walking up,
/// and never depends on what this machine happens to have installed.
fn tree(name: &str) -> sondc::scratch::Scratch {
    let base = scratch(name);
    let out = Command::new("cp")
        .arg("-R")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("lib"))
        .arg(&base)
        .output()
        .unwrap();
    assert!(out.status.success(), "the tree needs a lib/ of its own");
    base
}

#[test]
fn a_module_no_entry_measures_is_named_instead_of_passing_unnoticed() {
    let base = tree("orphan");
    // Measured, because its own test file covers it.
    write(&base.join("src/brakes.snd"), "fn apply_brakes() -> i64 { 2 }\n");
    write(
        &base.join("src/brakes_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"brakes.snd\"\n\
         test \"apply_brakes\" { assert_eq(apply_brakes(), 2) }\n",
    );
    // In nobody's denominator: no test file of its own, and no entry includes it.
    write(&base.join("src/forgotten.snd"), "fn nobody_measures_me() -> i64 { 7 }\n");

    let (rc, output) = sond_test_dir(&base.join("src"));
    assert_ne!(rc, 0, "a tree with unmeasured code must not pass:\n{output}");
    assert!(
        output.contains("forgotten.snd"),
        "the report has to name the file, not just count it:\n{output}"
    );
    assert!(
        !output.contains("brakes.snd\n") || output.contains("apply_brakes"),
        "the measured module must not be accused:\n{output}"
    );

    // Give it a gate and the same tree passes: the check is about coverage, not about file count.
    write(
        &base.join("src/forgotten_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"forgotten.snd\"\n\
         test \"measures\" { assert_eq(nobody_measures_me(), 7) }\n",
    );
    let (rc, output) = sond_test_dir(&base.join("src"));
    assert_eq!(rc, 0, "once every module is measured the tree passes:\n{output}");
}

#[test]
fn a_failing_test_anywhere_in_the_tree_fails_the_run() {
    let base = tree("red");
    write(&base.join("src/fine.snd"), "fn fine() -> i64 { 1 }\n");
    write(
        &base.join("src/fine_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"fine.snd\"\n\
         test \"passes\" { assert_eq(fine(), 1) }\n",
    );
    write(&base.join("src/broken.snd"), "fn broken() -> i64 { 1 }\n");
    write(
        &base.join("src/broken_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"broken.snd\"\n\
         test \"fails\" { assert_eq(broken(), 999) }\n",
    );
    let (rc, output) = sond_test_dir(&base.join("src"));
    assert_ne!(rc, 0, "one red gate is a red tree:\n{output}");
    assert!(output.contains("broken_test.snd"), "and it names which one:\n{output}");
}

#[test]
fn a_gate_that_never_finishes_is_a_named_failure_and_not_a_stalled_run() {
    // A test that hangs does not fail: it holds the whole tree with nothing on screen, and the
    // run reads as "slow today" until somebody gets tired of waiting. The first real tree this
    // was pointed at sat on one gate until the deadline outside it fired, and the report said
    // nothing at all: the same silence a green run has.
    let base = tree("hung");
    write(&base.join("src/quick.snd"), "fn quick() -> i64 { 1 }\n");
    write(
        &base.join("src/quick_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"quick.snd\"\n\
         test \"passes\" { assert_eq(quick(), 1) }\n",
    );
    write(&base.join("src/slow.snd"), "fn slow() -> i64 { 1 }\n");
    write(
        &base.join("src/slow_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"slow.snd\"\n\
         test \"spins\" { let mut i = 0\n for i >= 0 { i = i + 1 }\n assert_eq(slow(), 1) }\n",
    );

    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_sond"))
        .arg("test")
        .arg("--timeout=20")
        .arg(base.join("src"))
        .output()
        .expect("sond runs");
    let mut output = String::from_utf8_lossy(&out.stdout).into_owned();
    output.push_str(&String::from_utf8_lossy(&out.stderr));

    assert!(
        started.elapsed() < std::time::Duration::from_secs(300),
        "the run has to end on its own, not wait to be killed"
    );
    assert_ne!(out.status.code().unwrap_or(-1), 0, "a hung gate is a red tree:\n{output}");
    assert!(
        output.contains("slow_test.snd"),
        "and the report names the gate that hung:\n{output}"
    );
    assert!(
        output.contains("quick_test.snd") || output.contains("1 gate"),
        "the gates that did finish are still reported:\n{output}"
    );
}

/// Every process still running out of the scratch of that run of `sond`, wherever it put it.
///
/// The scratch is named `.sond-<pid>-<random>`, so the pid in the path is what ties a process to
/// the run that started it, with no need to know which directory the temp dir happened to be.
fn survivors(pid: u32) -> Vec<u32> {
    let marker = format!("/.sond-{pid}-");
    let mut alive = Vec::new();
    let Ok(procs) = std::fs::read_dir("/proc") else { return alive };
    for e in procs.flatten() {
        let Ok(p) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        if let Ok(exe) = std::fs::read_link(format!("/proc/{p}/exe"))
            && exe.to_string_lossy().contains(&marker)
        {
            alive.push(p);
        }
    }
    alive
}

/// A killed gate leaves a grandchild spinning, and that grandchild holds the run open.
///
/// `Child::kill` reaches the one process `sond` spawned. But the harness forks a child per test
/// so a crashing test cannot take the run down with it, so what is actually spinning is a
/// GRANDchild: SIGKILL never reaches it. Measured on this tree: after the run printed its report
/// and exited, two gates were still at 100% of a core 14 and 5 minutes later, and because they
/// still held the inherited stdout, the same run that finished in 20s writing to a file had not
/// returned after 200s through a pipe.
#[test]
fn a_hung_gate_leaves_no_descendant_spinning() {
    let base = tree("descendants");
    write(&base.join("src/slow.snd"), "fn slow() -> i64 { 1 }\n");
    write(
        &base.join("src/slow_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"slow.snd\"\n\
         test \"spins\" { let mut i = 0\n for i >= 0 { i = i + 1 }\n assert_eq(slow(), 1) }\n",
    );

    let log = base.join("output.txt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_sond"))
        .arg("test")
        .arg("--timeout=20")
        .arg(base.join("src"))
        .stdout(std::fs::File::create(&log).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .expect("sond runs");
    let pid = child.id();
    child.wait().expect("the run ends on its own");

    // The grandchild is killed by its own path, not by ours: give the kernel a moment to reap it.
    let mut alive = Vec::new();
    for _ in 0..50 {
        alive = survivors(pid);
        if alive.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // Leave the machine no worse off than the assert found it.
    for p in &alive {
        let _ = Command::new("kill").arg("-9").arg(p.to_string()).status();
    }
    assert!(
        alive.is_empty(),
        "the run ended but {} process(es) are still spinning: {alive:?}",
        alive.len()
    );
}

/// A gate that could not even be STARTED is not a gate that hung.
///
/// The two answers arrive at the same place (no verdict), and the driver reported both as
/// "did not finish", so a machine with no compiler on it produced a report that said the tests
/// were slow. The concrete way this shows up under load is `ETXTBSY`: another process forked
/// while the gate binary was still open for writing, `exec` refuses, and a run that was fine
/// gets filed as hung.
#[test]
fn a_gate_that_could_not_be_started_says_so_instead_of_reading_as_a_hang() {
    let base = tree("no-compiler");
    write(&base.join("src/thing.snd"), "fn thing() -> i64 { 1 }\n");
    write(
        &base.join("src/thing_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"thing.snd\"\n\
         test \"t\" { assert_eq(thing(), 1) }\n",
    );

    // A `sond` with no `sondc` beside it, and nothing on PATH either.
    let alone = base.join("bin");
    std::fs::create_dir_all(&alone).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_sond"), alone.join("sond")).unwrap();

    let out = run_with_retries(
        Command::new(alone.join("sond"))
            .arg("test")
            .arg("--timeout=20")
            .arg(base.join("src"))
            .env("PATH", ""),
    );
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));

    assert_ne!(out.status.code().unwrap_or(-1), 0, "no compiler is not a pass:\n{text}");
    assert!(
        !text.contains("HUNG") && !text.contains("did not finish"),
        "a compiler that cannot be run is not a hang:\n{text}"
    );
    assert!(
        text.contains("sondc"),
        "and the report says what could not be started:\n{text}"
    );
}

/// A gate whose denominator is empty is not a gate that passes.
///
/// `covered * 100 / n` with n = 0 is a divide by zero: the harness died with the line half
/// printed (`coverage 0/0 (`), and the run had no verdict at all. And had it survived, the gate
/// reads `0 * 100 < 80 * 0`, which is false: measuring nothing would have passed at 100%.
/// Found on `x509/realcert_test.snd`, whose includes are all measured by gates of their own.
#[test]
fn a_gate_that_measures_nothing_fails_instead_of_passing_at_full_marks() {
    let base = tree("no-denominator");
    // Includes only the test harness, which is never instrumented: nothing to measure.
    write(
        &base.join("src/empty_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ntest \"t\" { assert_eq(1, 1) }\n",
    );

    let out = Command::new(env!("CARGO_BIN_EXE_sond"))
        .arg("test")
        .arg(base.join("src/empty_test.snd"))
        .output()
        .expect("sond runs");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));

    assert_ne!(out.status.code().unwrap_or(-1), 0, "measuring nothing is not a pass:\n{text}");
    assert!(
        text.contains("nothing measured"),
        "and the report says the denominator is empty rather than dying mid-line:\n{text}"
    );
}

/// A function named without its lines is not actionable.
///
/// `tls_handshake_auth` is 130 lines; "not fully covered: tls_handshake_auth" leaves whoever
/// has to close the gap reading the whole thing to guess which seven of its thirty-two points
/// never ran. The report has to say WHERE.
#[test]
fn a_partly_covered_function_names_the_lines_that_never_ran() {
    let base = tree("lines");
    // The `if` arm of `classify` runs; its `else` arm does not.
    write(
        &base.join("src/engine.snd"),
        "fn classify(n: i64) -> i64 {\n\
         \x20   if n == 0 {\n\
         \x20       return 10\n\
         \x20   } else {\n\
         \x20       return 20\n\
         \x20   }\n\
         }\n",
    );
    write(
        &base.join("src/engine_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"engine.snd\"\n\
         test \"zero\" { assert_eq(classify(0), 10) }\n",
    );

    let out = Command::new(env!("CARGO_BIN_EXE_sond"))
        .arg("test")
        .arg(base.join("src/engine_test.snd"))
        .output()
        .expect("sond runs");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));

    assert!(text.contains("classify"), "the function is named:\n{text}");
    // Line 5 of engine.snd is `return 20`, the only statement the test never reaches.
    assert!(
        text.contains("engine.snd:5"),
        "and the line that never ran is named, file and all:\n{text}"
    );
}

/// The other kind of empty denominator: one that was handed to somebody else.
///
/// `x509/realcert_test.snd` drives the DER walk with a real certificate, and every
/// module it includes has a `_test.snd` next door. Measuring those again here would make the
/// figure mean "what this file happens to include", so it answers for nothing NEW, and that
/// is the system working, not a hole. It must not be read as the failure above.
#[test]
fn a_gate_whose_modules_are_all_measured_next_door_is_not_a_hole() {
    let base = tree("delegated");
    write(&base.join("src/bytes.snd"), "fn push_one() -> i64 { 2 }\n");
    write(
        &base.join("src/bytes_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"bytes.snd\"\n\
         test \"push_one\" { assert_eq(push_one(), 2) }\n",
    );
    write(
        &base.join("src/integration_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"bytes.snd\"\n\
         test \"together\" { assert_eq(push_one(), 2) }\n",
    );

    let out = Command::new(env!("CARGO_BIN_EXE_sond"))
        .arg("test")
        .arg(base.join("src/integration_test.snd"))
        .output()
        .expect("sond runs");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));

    assert_eq!(out.status.code().unwrap_or(-1), 0, "nothing is unmeasured here:\n{text}");
    assert!(
        !text.contains("nothing measured"),
        "an empty denominator that was DELEGATED is not the hole:\n{text}"
    );
    assert!(
        text.contains("measured by their own gates"),
        "and the report says where the code is measured instead:\n{text}"
    );
}

/// A file with no code a gate could ever measure is not a hole in the tree.
///
/// `x86_64/linux/testing.snd` holds `assert` and its siblings and nothing else; the coverage
/// build never instruments a single one of them, so no entry can ever "answer for" it. Listing
/// it as unmeasured asks for a gate that could not exist. Same for a file of pure constants.
#[test]
fn a_file_with_nothing_to_measure_is_not_reported_as_unmeasured() {
    let base = tree("nothing-to-measure");
    write(&base.join("src/ports.snd"), "let PORT_HTTP = 80\nlet PORT_HTTPS = 443\n");
    // The harness itself, in the swept directory: every function in it is one the coverage
    // build skips by name, so no entry can ever answer for it.
    std::fs::copy(base.join("lib/x86_64/linux/testing.snd"), base.join("src/testing.snd")).unwrap();
    write(&base.join("src/engine.snd"), "fn start() -> i64 { 1 }\n");
    write(
        &base.join("src/engine_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"engine.snd\"\n\
         test \"start\" { assert_eq(start(), 1) }\n",
    );

    let (_, output) = sond_test_dir(&base.join("src"));
    assert!(
        !output.contains("ports.snd"),
        "a file of constants has no gate to give it:\n{output}"
    );
    assert!(
        !output.contains("testing.snd"),
        "and neither has the test harness itself:\n{output}"
    );
}

/// Asking about a file produces no artefact, whatever the question is.
///
/// A cache hit copies a binary to `output` (which, without `-o`, is the source's base name in
/// the CALLER's working directory) and returns before anyone reads the question. It was fixed
/// once for `--entry-info`, because `sond test <dir>` left an ELF beside every source.
/// `--emit-header` was left out, and there the damage is worse: `tools/install.sh` redirects its
/// output into the file it PUBLISHES, so with a warm cache the header that ships is the line
/// "sondc: wrote native x86-64 binary ...".
///
/// That is why the case walks `sondc::QUERIES` instead of naming one flag: fixing today's and
/// leaving the list open is what had to be done twice.
#[test]
fn asking_what_a_file_is_never_writes_a_binary() {
    let base = scratch("query-no-artefact");
    let source = base.join("engine.snd");
    write(&source, "fn start() -> i64 { 1 }\nfn main() -> i64 { start() - 1 }\n");

    // Build it once, so the query below meets a warm cache: that is the path that wrote the file.
    let output = Command::new(env!("CARGO_BIN_EXE_sondc"))
        .arg(&source)
        .arg("-o")
        .arg(base.join("engine-build"))
        .output()
        .expect("sondc runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    assert!(!sondc::QUERIES.is_empty(), "the query list must not be empty");
    for query in sondc::QUERIES {
        let cwd = base.join(format!("cwd{}", query.trim_start_matches('-')));
        std::fs::create_dir_all(&cwd).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_sondc"))
            .current_dir(&cwd)
            .arg(query)
            .arg(&source)
            .output()
            .expect("sondc runs");
        assert!(
            output.status.success(),
            "`{query}`: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let answer = String::from_utf8_lossy(&output.stdout);
        assert!(
            !answer.contains("wrote native"),
            "`{query}` replied with a build report instead of the answer: {answer}"
        );
        assert!(!answer.trim().is_empty(), "`{query}` answered nothing");

        let left_behind: Vec<String> = std::fs::read_dir(&cwd)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(left_behind.is_empty(), "`{query}` left {left_behind:?} in the working directory");
    }
}

/// A file NAMED like a suite that declares no tests is a dead suite, not a module without a gate.
///
/// `lib/x86_64/linux/capture_test.snd` was a `main` returning 1 on failure. It declared zero
/// `test` blocks, so the runner never collected it, `capture.snd` ended up in nobody's
/// denominator, and the report accused `capture.snd`, the module, of missing a gate that was
/// sitting next to it, written and dead. Whoever reads that goes looking for a test file that
/// already exists.
///
/// And when everything the dead suite includes is measured somewhere else, it has nothing left to
/// answer for, gets filed as "nothing here a gate could read", and vanishes from the report
/// entirely: a file whose whole purpose is to test something, running nothing, reported as fine.
#[test]
fn a_file_named_like_a_suite_that_declares_no_tests_is_named_as_one() {
    let base = tree("dead-suite");
    write(&base.join("src/engine.snd"), "fn start() -> i64 { 1 }\n");
    // Named `_test.snd`, and not a suite: it checks by returning 1, the way these files were
    // written before `test` blocks existed.
    write(
        &base.join("src/engine_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"engine.snd\"\n\
         fn main() -> i64 { if start() != 1 { return 1 } 0 }\n",
    );
    // Measured by a gate of its own, so the dead suite next to it answers for nothing new: this
    // is the shape that used to disappear without a word.
    write(&base.join("src/brakes.snd"), "fn apply_brakes() -> i64 { 2 }\n");
    write(
        &base.join("src/brakes_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"brakes.snd\"\n\
         test \"apply_brakes\" { assert_eq(apply_brakes(), 2) }\n",
    );
    write(
        &base.join("src/together_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"brakes.snd\"\n\
         fn checks() -> i64 { apply_brakes() }\n",
    );

    let (rc, output) = sond_test_dir(&base.join("src"));
    assert_ne!(rc, 0, "a tree with a suite that runs nothing must not pass:\n{output}");
    assert!(
        output.contains("NO TESTS"),
        "a dead suite needs a category of its own: it is not a module missing a gate, it is a \
         gate missing its tests:\n{output}"
    );
    for f in ["engine_test.snd", "together_test.snd"] {
        assert!(
            output.lines().any(|l| l.contains("NO TESTS") && l.ends_with(f)),
            "{f} declares no tests and has to be named as such:\n{output}"
        );
    }
    assert!(
        !output.lines().any(|l| l.contains("NO GATE") && l.ends_with("/engine.snd")),
        "the module has a test file, written and dead: accusing IT sends the reader looking for \
         a file that already exists:\n{output}"
    );

    // Give each one a real test block and the same tree passes: the check is about tests that
    // run, not about file names.
    write(
        &base.join("src/engine_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"engine.snd\"\n\
         test \"start\" { assert_eq(start(), 1) }\n",
    );
    write(
        &base.join("src/together_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"brakes.snd\"\n\
         test \"together\" { assert_eq(apply_brakes(), 2) }\n",
    );
    let (rc, output) = sond_test_dir(&base.join("src"));
    assert_eq!(rc, 0, "with every suite declaring tests the tree passes:\n{output}");
}

#[test]
fn a_lambda_counts_for_the_coverage_of_the_function_it_was_written_in() {
    // The branches live in a lambda that the function calls; the test only ever takes one of them.
    // A lambda is lifted to its own `lmbd_anon_<n>` function, and that must not take its branches
    // out of the gate: moving code into a lambda cannot make it count for less.
    let base = tree("lambda-scope");
    write(
        &base.join("src/classify.snd"),
        "fn classify(x: i64) -> i64 {\n\
         \x20   let c = fn(a: i64) -> i64 {\n\
         \x20       if a < 0 { return 1 }\n\
         \x20       if a < 10 { return 2 }\n\
         \x20       if a < 100 { return 3 }\n\
         \x20       if a < 1000 { return 4 }\n\
         \x20       5\n\
         \x20   }\n\
         \x20   c(x)\n\
         }\n",
    );
    write(
        &base.join("src/classify_test.snd"),
        "include \"x86_64/linux/testing.snd\"\ninclude \"classify.snd\"\n\
         test \"one branch\" { assert_eq(classify(5), 2) }\n",
    );
    let (rc, output) = sond_test_dir(&base.join("src"));
    assert_ne!(rc, 0, "the lambda's untested branches must fail the gate:\n{output}");
    assert!(output.contains("coverage"), "it fails for coverage:\n{output}");
}

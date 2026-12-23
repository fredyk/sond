// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! `sond`: the Sond toolchain driver (in the spirit of `go` / `cargo`).
//!
//! It orchestrates the `sondc` compiler:
//!   sond test  <file.snd>   build the file's `test "..." { .. }` blocks and run them
//!   sond build <file.snd>   compile the file to a native binary
//!   sond run   <file.snd>   compile the file and run it
//!   sond iface-hash <dir-or-file>   the contract hash of a module (RFC-0006)
//!   sond verify [deps.snd]  recompute both hashes of every pinned module from the cache
//!   sond pkg build <lib> <pkg>   every library module as a prebuilt archive (`sondc::pkg`)
//!
//! `sond test` compiles with `sondc --test` (which synthesizes a harness that runs each
//! test) to a temporary binary, runs it, and propagates its exit code, nonzero if any
//! test failed.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

/// Locate `sondc`: prefer one sitting next to this `sond` binary, else fall back to `PATH`.
fn find_sondc() -> PathBuf {
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sib = dir.join("sondc");
        if sib.exists() {
            return sib;
        }
    }
    PathBuf::from("sondc")
}

fn usage() -> ExitCode {
    eprintln!(
        "usage: sond <command> [args]\n\n\
         commands:\n  \
         test  <file.snd>   build the file's test blocks and run them\n  \
         test  <dir>        run every gate in the tree, and name what no gate reads\n  \
         \x20                 (--timeout=N seconds per gate, default 600)\n  \
         build <file.snd>   compile the file to a native binary\n  \
         run   <file.snd>   compile the file and run it\n  \
         iface-hash [--text] <dir-or-file>\n  \
         \x20                 the contract hash of a module (--text: the interface it is taken over)\n  \
         verify [deps.snd]  recompute both hashes of every pinned module from the cache\n  \
         pkg build <lib> <pkg> [--target x86_64-linux|aarch64-linux]... [--include <dir>] [-j N]\n  \
         \x20                 every library module as a prebuilt archive pkg/<target>/<module>.a,\n  \
         \x20                 and with --include its C and Sond headers"
    );
    ExitCode::from(2)
}

/// Runs a compiled binary and returns its exit code as this process's code.
fn run_binary(path: &PathBuf) -> ExitCode {
    match Command::new(path).status() {
        Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
        Err(e) => {
            eprintln!("sond: cannot run `{}`: {e}", path.display());
            ExitCode::FAILURE
        }
    }
}

unsafe extern "C" {
    /// `kill(2)`. A negative `pid` signals every process in that process group.
    fn kill(pid: i32, sig: i32) -> i32;
}

/// Spawns `cmd` as the leader of a process group of its own, so the whole tree it grows can be
/// signalled later with one call.
///
/// Nothing that `sond` starts is ever a single process. The test harness forks a child per test
/// so a crashing test cannot take the run down with it, which puts the code that actually spins
/// one level below whatever `Child::kill` can reach. Without a group of its own, killing a hung
/// gate kills the bookkeeping and leaves the loop running.
fn spawn_in_group(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
    // ETXTBSY is not a failure, it is a race: another process forked while this binary was still
    // open for writing, and `exec` refuses until that descriptor is gone. It shows up exactly
    // when the machine is busy, which is when a run can least afford to be filed as broken.
    for _ in 0..50 {
        match cmd.spawn() {
            Err(e) if e.raw_os_error() == Some(26) => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            other => return other,
        }
    }
    cmd.spawn()
}

/// SIGKILL to a process group, by the group leader's pid.
fn kill_group(leader: u32) {
    // SAFETY: kill(2) with a negative pid and SIGKILL; the pid is one this process spawned and
    // has not reaped, so it cannot have been reused by an unrelated process.
    unsafe {
        kill(-(leader as i32), 9);
    }
}

/// Waits for `child` up to `deadline`, killing it if it runs past. `None` means it was killed.
///
/// A gate that never finishes does not fail: it holds the run with nothing on screen, which reads
/// exactly like a slow machine until somebody gives up. So the wait has a deadline HERE, in the
/// tool, rather than in whatever the caller happened to wrap the command in.
///
/// What gets killed is the process GROUP, not the process. A grandchild that survives keeps a
/// core at 100% for as long as the machine is up, and (because it inherited the run's stdout)
/// it holds that pipe open: the same run finished in 20s writing to a file and had not returned
/// after 200s through a pipe. `child` must therefore come from `spawn_in_group`.
fn wait_for(mut child: std::process::Child, deadline: std::time::Duration) -> Option<bool> {
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // The leader is gone, its group may not be: a test that forked a server and left
                // before serving it leaves a child alive, holding its listening socket, with the
                // gate's own executable deleted. Nothing in the group outlives the run.
                kill_group(child.id());
                return Some(status.success());
            }
            Ok(None) => {
                if started.elapsed() >= deadline {
                    kill_group(child.id());
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => {
                kill_group(child.id());
                return Some(false);
            }
        }
    }
}

/// Whether sondc's exit code means it crashed (an uncaught panic exits 101), not that it refused
/// the program. A crash is a bug in the compiler and is reported as one.
fn compiler_crashed(code: Option<i32>) -> bool {
    code == Some(101)
}

/// Compiles `file` via `sondc` with the given extra flags to `out`. Returns true on success.
fn compile(sondc: &PathBuf, file: &str, out: &PathBuf, extra: &[&str]) -> bool {
    let mut cmd = Command::new(sondc);
    // Hide sondc's "wrote native binary" note (stdout); keep its stderr for real errors.
    cmd.args(extra)
        .arg(file)
        .arg("-o")
        .arg(out)
        .stdout(Stdio::null());
    match cmd.status() {
        Ok(s) if s.success() => true,
        Ok(s) if compiler_crashed(s.code()) => {
            eprintln!("sond: the compiler crashed on {file} (an internal error, reported above); this is not a failing test");
            false
        }
        Ok(_) => false,
        Err(e) => {
            eprintln!("sond: cannot run sondc: {e}");
            false
        }
    }
}

/// A scratch directory of this run's own, removed when it goes out of scope.
///
/// The compiled test harness cannot be named after the source file. `mod.snd` is `mod.snd` in
/// every directory on the machine, and `sond` runs many at a time: several builds, `make
/// -j`, two terminals. Sharing one path means one run executes the binary another just wrote,
/// or deletes it out from under a run that is still going. Measured on twenty concurrent pairs
/// of a passing and a failing file: the failing one reported success four times.
///
/// The name is unpredictable and the directory is created, never opened: `create_dir` fails if
/// the name is taken, so exclusivity comes from the kernel and not from hoping the number is
/// unused. 0700 keeps another user on the machine from putting a binary where this one is about
/// to run.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Option<Scratch> {
        use std::os::unix::fs::PermissionsExt;
        let base = env::temp_dir();
        for attempt in 0..64u32 {
            let n = jitter(attempt);
            let dir = base.join(format!(".sond-{}-{n:016x}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
                    return Some(Scratch { dir });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    eprintln!("sond: cannot create a scratch directory in {}: {e}", base.display());
                    return None;
                }
            }
        }
        eprintln!("sond: cannot create a scratch directory in {}", base.display());
        None
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Clears the scratch of runs that are no longer alive: the processes first, then the directory.
///
/// `Drop` does not run on SIGKILL, and Ctrl-C at the terminal reaches `sond` but not a gate that
/// now lives in a process group of its own. Whoever makes the mess cannot be the only one who
/// clears it, so every run starts by reconciling: if the pid in a scratch name is not a live
/// `sond`, that run is over and whatever is still executing out of its directory is an orphan
/// holding a core.
///
/// A pid that IS a live `sond` is left strictly alone. Several can run at once (concurrent
/// builds, `make -j`, two terminals), and a sweep that cannot tell them apart deletes the binary
/// the run next door is about to execute.
fn sweep_leftovers() {
    let base = env::temp_dir();
    let Ok(entries) = std::fs::read_dir(&base) else { return };
    let mut dead: Vec<PathBuf> = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(leftover) = name.strip_prefix(".sond-") else { continue };
        let Some((pid, _)) = leftover.split_once('-') else { continue };
        let Ok(pid) = pid.parse::<u32>() else { continue };
        if !is_a_live_sond(pid) {
            dead.push(e.path());
        }
    }
    if dead.is_empty() {
        return;
    }
    kill_what_runs_from(&dead);
    for d in &dead {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// Is `pid` a running `sond`? A pid alone is not enough: pids are reused, and a scratch whose
/// number now belongs to something else is an orphan just the same.
fn is_a_live_sond(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        Ok(c) => c.trim_end() == "sond",
        Err(_) => false,
    }
}

/// SIGKILL to every process whose executable lives under one of `dirs`.
fn kill_what_runs_from(dirs: &[PathBuf]) {
    let Ok(procs) = std::fs::read_dir("/proc") else { return };
    for e in procs.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) else { continue };
        if dirs.iter().any(|d| exe.starts_with(d)) {
            // SAFETY: kill(2) on a pid read from /proc; the worst a reused pid can do here is
            // outlive the check, and the executable path is the one this tool wrote.
            unsafe {
                kill(pid as i32, 9);
            }
        }
    }
}

/// 64 unpredictable bits, from the kernel when it will give them and from the clock when it will
/// not. Only the name depends on this; whether the directory is ours is decided by `create_dir`.
fn jitter(attempt: u32) -> u64 {
    use std::io::Read;
    let mut b = [0u8; 8];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom")
        && f.read_exact(&mut b).is_ok()
    {
        return u64::from_ne_bytes(b);
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    t.wrapping_mul(6364136223846793005).wrapping_add(attempt as u64)
}

/// The per-gate deadline from `--timeout=N` seconds (default 600).
fn deadline(args: &[String]) -> std::time::Duration {
    std::time::Duration::from_secs(
        args.iter()
            .find_map(|a| a.strip_prefix("--timeout="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(600),
    )
}

/// The coverage threshold from `--min-coverage=N` (default 80).
fn min_coverage(args: &[String]) -> u32 {
    args.iter()
        .find_map(|a| a.strip_prefix("--min-coverage="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(80)
}

/// What a gate run came back with.
///
/// `Fail` and `NoStart` both end in "no verdict", and reporting them the same way is how a
/// machine with no compiler on it produced a report saying the tests were slow. They are
/// different facts and the run says which one it got.
enum Verdict {
    Pass,
    Fail,
    Hung,
    NoStart(String),
}

/// Mandatory gate: compile the file's `test` blocks with coverage instrumentation and run
/// them. Returns true iff every test passed AND coverage met the threshold. The run's output
/// (per-test results + the coverage line) goes to the user. This is what makes tests a
/// compilation requirement, no artifact is produced unless it holds.
fn run_gated_tests(sondc: &PathBuf, file: &str, min_cov: u32) -> bool {
    match run_gated_tests_deadline(sondc, file, min_cov, None) {
        Verdict::Pass => true,
        Verdict::NoStart(e) => {
            eprintln!("sond: {e}");
            false
        }
        _ => false,
    }
}

/// The gate, with an optional deadline covering the compile AND the run.
///
/// `Hung` means it was killed for running past the deadline, which is a different answer from
/// `Fail` and has to be reported as its own thing: "did not finish" is what a hung test looks
/// like, and calling it a failure hides which one it was.
fn run_gated_tests_deadline(
    sondc: &PathBuf,
    file: &str,
    min_cov: u32,
    deadline: Option<std::time::Duration>,
) -> Verdict {
    let Some(scratch) = Scratch::new() else {
        return Verdict::NoStart("cannot create a scratch directory".to_string());
    };
    let testbin = scratch.join("gate");
    let min = format!("--min-coverage={min_cov}");
    let flags = ["--test", "--coverage", min.as_str()];
    let verdict = match deadline {
        None => {
            if !compile(sondc, file, &testbin, &flags) {
                return Verdict::Fail;
            }
            match Command::new(&testbin).status() {
                Ok(s) if s.success() => Verdict::Pass,
                Ok(_) => Verdict::Fail,
                Err(e) => Verdict::NoStart(format!("cannot run the gate for {file}: {e}")),
            }
        }
        Some(p) => {
            let started = std::time::Instant::now();
            let child = match spawn_in_group(
                Command::new(sondc)
                    .args(flags)
                    .arg(file)
                    .arg("-o")
                    .arg(&testbin)
                    .stdout(Stdio::null()),
            ) {
                Ok(h) => h,
                Err(e) => {
                    return Verdict::NoStart(format!("cannot run `{}`: {e}", sondc.display()));
                }
            };
            match wait_for(child, p) {
                None => return Verdict::Hung,
                Some(false) => return Verdict::Fail,
                Some(true) => {}
            }
            let left = p.saturating_sub(started.elapsed());
            let child = match spawn_in_group(&mut Command::new(&testbin)) {
                Ok(h) => h,
                Err(e) => {
                    return Verdict::NoStart(format!("cannot run the gate for {file}: {e}"));
                }
            };
            match wait_for(child, left) {
                None => Verdict::Hung,
                Some(true) => Verdict::Pass,
                Some(false) => Verdict::Fail,
            }
        }
    };
    // A failed test can leave a child of its own blocked (a fake server in `accept`). It holds
    // this run's output, so whoever reads the run through a pipe would wait for ever.
    kill_what_runs_from(std::slice::from_ref(&scratch.dir));
    verdict
}

/// What `sondc --entry-info` says about one file: how many `test` blocks it declares, and which
/// files its coverage gate answers for.
struct EntryInfo {
    tests: usize,
    covers: Vec<PathBuf>,
    /// Functions of its own a gate could measure. Zero means no gate can exist for this file
    /// (a header of constants, or the test harness, whose every function the coverage build skips),
    /// so it is not a hole in the tree, and asking for a `_test.snd` beside it asks for a gate
    /// that would measure nothing.
    measurable: usize,
}

/// `Err` is the compiler not running at all: a different fact from a file that does not
/// resolve, and one that makes every answer after it meaningless. `Ok(None)` is the file.
fn entry_info(sondc: &PathBuf, file: &Path) -> Result<Option<EntryInfo>, String> {
    let out = match Command::new(sondc).arg("--entry-info").arg(file).output() {
        Ok(o) => o,
        Err(e) => return Err(format!("cannot run `{}`: {e}", sondc.display())),
    };
    if !out.status.success() {
        // A file that does not even resolve is not silently skipped: it is not measured either.
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(Some(EntryInfo {
        tests: text
            .lines()
            .find_map(|l| l.strip_prefix("tests: "))
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
        covers: text
            .lines()
            .filter_map(|l| l.strip_prefix("covers: "))
            .map(PathBuf::from)
            .collect(),
        measurable: text
            .lines()
            .find_map(|l| l.strip_prefix("measurable: "))
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
    }))
}

/// Every `.snd` under `dir`, sorted, so a run reports the same order twice.
fn snd_files(dir: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "snd") {
                v.push(p);
            }
        }
    }
    v.sort();
    v
}

/// `sond test <dir>`: run every gate in the tree, then say what no gate reads.
///
/// A single file passing its own gate says nothing about the tree it lives in. A module that no
/// entry includes and that has no test file of its own is in NOBODY's denominator: it ships
/// unread, and every command in this toolchain reports success, because nobody ever pointed one
/// at it.
///
/// Which files an entry answers for is not decided here: it is asked of `sondc --entry-info`,
/// which reports the same scope the gate itself runs on.
/// Whether the NAME of a file promises a test suite. `<name>_test.snd` is the one shape the whole
/// toolchain reads as "the gate of `<name>`": the runner collects it, `cov_scope` takes what it
/// includes out of everybody else's denominator, and the tree report stops asking for a gate next
/// to `<name>`. A file that takes that name owes tests.
fn is_suite(f: &Path) -> bool {
    f.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("_test.snd"))
}

fn test_tree(sondc: &PathBuf, dir: &Path, min_cov: u32, deadline: std::time::Duration) -> ExitCode {
    let files = snd_files(dir);
    if files.is_empty() {
        eprintln!("sond test: no .snd files under `{}`", dir.display());
        return ExitCode::from(2);
    }

    let mut measured: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut entries: Vec<PathBuf> = Vec::new();
    let mut without_tests: Vec<PathBuf> = Vec::new();
    let mut unreadable: Vec<PathBuf> = Vec::new();
    for f in &files {
        match entry_info(sondc, f) {
            Ok(Some(info)) if info.tests > 0 => {
                entries.push(f.clone());
                for c in info.covers {
                    measured.insert(std::fs::canonicalize(&c).unwrap_or(c));
                }
            }
            // A file NAMED like a suite that declares no `test` block is a dead gate, and it gets
            // said out loud. Before this, the runner simply skipped it and then accused the module
            // beside it of having no test file, while the test file sat right there, written and
            // dead. Whoever read that went looking for a file that already existed. So what such a
            // file covers counts as spoken for: the fault is one, and it is the missing tests.
            Ok(Some(info)) if is_suite(f) => {
                without_tests.push(f.clone());
                measured.insert(std::fs::canonicalize(f).unwrap_or_else(|_| f.clone()));
                for c in info.covers {
                    measured.insert(std::fs::canonicalize(&c).unwrap_or(c));
                }
            }
            // Nothing here a gate could read, so there is no gate to ask for.
            Ok(Some(info)) if info.measurable == 0 => {
                measured.insert(std::fs::canonicalize(f).unwrap_or_else(|_| f.clone()));
            }
            Ok(Some(_)) => {}
            Ok(None) => unreadable.push(f.clone()),
            // With no compiler there is nothing to say about the tree: reporting every file as
            // unmeasured would be a diagnosis of the code for a fault of the machine.
            Err(e) => {
                eprintln!("sond: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut failed: Vec<PathBuf> = Vec::new();
    let mut hung: Vec<PathBuf> = Vec::new();
    for e in &entries {
        println!("== {}", e.display());
        match run_gated_tests_deadline(sondc, &e.to_string_lossy(), min_cov, Some(deadline)) {
            Verdict::Pass => {}
            Verdict::Fail => failed.push(e.clone()),
            Verdict::Hung => {
                println!("   did not finish within {}s", deadline.as_secs());
                hung.push(e.clone());
            }
            Verdict::NoStart(msg) => {
                eprintln!("sond: {msg}");
                return ExitCode::FAILURE;
            }
        }
    }

    // A file is unmeasured unless some entry answers for it. An entry itself is a gate, not a
    // subject: it is measured by definition.
    let canon: std::collections::HashSet<PathBuf> = entries
        .iter()
        .map(|e| std::fs::canonicalize(e).unwrap_or_else(|_| e.clone()))
        .collect();
    let without_gate: Vec<&PathBuf> = files
        .iter()
        .filter(|f| {
            let c = std::fs::canonicalize(f).unwrap_or_else(|_| (*f).clone());
            !canon.contains(&c) && !measured.contains(&c)
        })
        .collect();

    println!();
    println!(
        "{} file(s), {} gate(s), {} failed, {} hung, {} unmeasured, {} without tests",
        files.len(),
        entries.len(),
        failed.len(),
        hung.len(),
        without_gate.len(),
        without_tests.len()
    );
    for f in &failed {
        println!("  FAILED   {}", f.display());
    }
    for f in &hung {
        println!("  HUNG     {}", f.display());
    }
    for f in &without_gate {
        println!("  NO GATE  {}", f.display());
    }
    for f in &without_tests {
        println!("  NO TESTS {}", f.display());
    }
    for f in &unreadable {
        println!("  UNREAD   {}", f.display());
    }
    if !without_gate.is_empty() {
        eprintln!(
            "sond: {} file(s) above are in no entry's coverage denominator: nothing measures \
             them. Give each one a `<name>_test.snd` beside it, or include it from an entry that \
             answers for it.",
            without_gate.len()
        );
    }
    if !without_tests.is_empty() {
        eprintln!(
            "sond: {} file(s) above are named `_test.snd` and declare no `test` block: they run \
             nothing, and their name is what tells the rest of the toolchain that what they \
             include is already measured. Give each one its `test` blocks, or rename it so it \
             stops answering for code it never reads.",
            without_tests.len()
        );
    }
    if failed.is_empty()
        && hung.is_empty()
        && without_gate.is_empty()
        && without_tests.is_empty()
        && unreadable.is_empty()
    {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        return usage();
    }
    if args.len() == 2 && args[1] == "--version" {
        println!("sond {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    sweep_leftovers();
    let sondc = find_sondc();
    match args[1].as_str() {
        "test" => {
            // sond test [--coverage] [--min-coverage=N] <file.snd>, forward the flags to
            // sondc --test; the file is the first non-flag argument.
            // sond test <lib.snd>, run a file's tests with the mandatory coverage gate.
            // This is for LIBRARIES (no `main` to build into an executable); the same gate
            // runs inside `sond build` for programs. Coverage is always measured and enforced.
            let rest = &args[2..];
            let Some(file) = rest.iter().find(|a| !a.starts_with('-')) else {
                eprintln!("sond test: missing <file.snd>");
                return ExitCode::from(2);
            };
            let path = std::path::Path::new(file);
            if path.is_dir() {
                return test_tree(&sondc, path, min_coverage(&args), deadline(&args));
            }
            if run_gated_tests(&sondc, file, min_coverage(&args)) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "build" => {
            // sond build <program.snd> [out], MANDATORY tests: the program's `test` blocks
            // must pass with >= the coverage threshold, or no binary is produced. Only then is
            // the real (uninstrumented) binary emitted. This is Sond's rule that you cannot
            // ship code that isn't tested.
            let rest = &args[2..];
            let mut positional = rest.iter().filter(|a| !a.starts_with('-'));
            let Some(file) = positional.next() else {
                eprintln!("sond build: missing <file.snd>");
                return ExitCode::from(2);
            };
            if !run_gated_tests(&sondc, file, min_coverage(&args)) {
                eprintln!(
                    "sond: build blocked: the program's tests must pass with at least {}% coverage \
                     before it can be built",
                    min_coverage(&args)
                );
                return ExitCode::FAILURE;
            }
            let out = positional
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(std::path::Path::new(file).file_stem().unwrap()));
            if compile(&sondc, file, &out, &[]) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "run" => {
            // sond run <program.snd>, same mandatory gate as build, then run the program.
            let rest = &args[2..];
            let Some(file) = rest.iter().find(|a| !a.starts_with('-')) else {
                eprintln!("sond run: missing <file.snd>");
                return ExitCode::from(2);
            };
            if !run_gated_tests(&sondc, file, min_coverage(&args)) {
                eprintln!(
                    "sond: run blocked: the program's tests must pass with at least {}% coverage",
                    min_coverage(&args)
                );
                return ExitCode::FAILURE;
            }
            let Some(scratch) = Scratch::new() else {
                return ExitCode::FAILURE;
            };
            let out = scratch.join("run");
            if !compile(&sondc, file, &out, &[]) {
                return ExitCode::FAILURE;
            }
            run_binary(&out)
        }
        "pkg" => pkg_command(&sondc, &args[2..]),
        "iface-hash" => {
            // sond iface-hash [--text] <dir-or-file>, the contract hash of a module: the hash of its
            // public interface, which a `contract` pin in deps.snd names (RFC-0006).
            let rest = &args[2..];
            let Some(target) = rest.iter().find(|a| !a.starts_with('-')) else {
                eprintln!("sond iface-hash: missing <dir-or-file>");
                return ExitCode::from(2);
            };
            let path = Path::new(target);
            let result = if rest.iter().any(|a| a == "--text") {
                sondc::iface::module_text(path)
            } else {
                sondc::iface::module_hash(path).map(|h| format!("sond:sha256:{h}\n"))
            };
            match result {
                Ok(out) => {
                    print!("{out}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("sond iface-hash: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "verify" => {
            // sond verify [deps.snd], every pinned module checked against both of its hashes, from
            // the cache alone.
            let deps = args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("deps.snd"));
            let Some(root) = sondc::deps::cache_root() else {
                eprintln!("sond verify: no package cache: set SOND_CACHE or HOME");
                return ExitCode::FAILURE;
            };
            match sondc::deps::verify_deps(&deps, &root) {
                Ok(report) => {
                    print!("{report}");
                    ExitCode::SUCCESS
                }
                Err(report) => {
                    print!("{report}");
                    ExitCode::FAILURE
                }
            }
        }
        other => {
            eprintln!("sond: unknown command `{other}`");
            usage()
        }
    }
}

#[cfg(test)]
mod compiler_crash_tests {
    use super::compiler_crashed;

    #[test]
    fn exit_101_is_a_compiler_crash_and_a_refusal_is_not() {
        assert!(compiler_crashed(Some(101)));
        assert!(!compiler_crashed(Some(1)));
        assert!(!compiler_crashed(Some(0)));
        assert!(!compiler_crashed(None));
    }
}

/// `sond pkg build <lib> <pkg> [--target T]... [--include DIR] [-j N]`: compiles every library
/// module under `<lib>` (`sondc::pkg::library_modules`) into its prebuilt object
/// `<pkg>/<T>/<module>.o` and meta `<module>.meta`, as `sondc <module> --pkg-module` writes them,
/// groups the objects in `<pkg>/<T>/libsond.a`, and lists them in `<pkg>/<T>/MANIFEST` keyed by
/// the compiler (`sondc --pkg-key`). A module that cannot be prebuilt for a target is listed in
/// `<pkg>/<T>/SKIPPED` with the compiler's first line, never silently dropped: a program that
/// includes it compiles it from source. With `--include`, every module built for the first
/// target also gets its C header (`<dir>/<module>.h`) and its Sond header (`<dir>/<module>.snd`).
fn pkg_command(sondc: &Path, rest: &[String]) -> ExitCode {
    let usage = || {
        eprintln!(
            "usage: sond pkg build <lib> <pkg> [--target x86_64-linux] [--include <dir>] [-j N]"
        );
        ExitCode::from(2)
    };
    if rest.first().map(String::as_str) != Some("build") {
        return usage();
    }
    let mut positional = Vec::new();
    let mut targets: Vec<String> = Vec::new();
    let mut include: Option<PathBuf> = None;
    let mut jobs = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut it = rest[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--target" => match it.next() {
                Some(t) if sondc::pkg::TARGETS.contains(&t.as_str()) => targets.push(t.clone()),
                other => {
                    eprintln!(
                        "sond pkg: unknown target `{}`; the targets are {}",
                        other.map_or("", |s| s.as_str()),
                        sondc::pkg::TARGETS.join(", ")
                    );
                    return ExitCode::from(2);
                }
            },
            "--include" => match it.next() {
                Some(d) => include = Some(PathBuf::from(d)),
                None => return usage(),
            },
            "-j" | "--jobs" => match it.next().and_then(|n| n.parse::<usize>().ok()).filter(|&n| n > 0) {
                Some(n) => jobs = n,
                None => return usage(),
            },
            f if f.starts_with('-') => return usage(),
            p => positional.push(PathBuf::from(p)),
        }
    }
    let [lib, out] = positional.as_slice() else { return usage() };
    if targets.is_empty() {
        targets.push(sondc::pkg::TARGETS[0].to_string());
    }
    targets.dedup();
    let Ok(lib) = std::path::absolute(lib) else { return usage() };
    if !lib.is_dir() {
        eprintln!("sond pkg: no library at {}", lib.display());
        return ExitCode::FAILURE;
    }
    for d in targets.iter().map(|t| out.join(t)).chain(include.clone()) {
        if d.exists() {
            eprintln!("sond pkg: {} already exists; objects are built into a new directory, never merged", d.display());
            return ExitCode::FAILURE;
        }
    }
    let modules = sondc::pkg::library_modules(&lib);
    if modules.is_empty() {
        eprintln!("sond pkg: no library module under {}", lib.display());
        return ExitCode::FAILURE;
    }
    // The modules are compiled from a copy of the library in a root named `lib`, the root an
    // `include` walks up to, and with a HOME of their own: whatever the library is called where it
    // sits (an installed `lib/sond`, a staged tree), every include resolves inside this library
    // and never in another one installed on the machine. The key does not depend on where the
    // tree is, so the objects stay fresh wherever the library is put next.
    let work_root = out.join(format!(".sond-pkg-work-{}", std::process::id()));
    let home = work_root.join("home");
    let src_lib = work_root.join("lib");
    if let Err(e) = std::fs::create_dir_all(&home).and_then(|_| copy_tree(&lib, &src_lib)) {
        eprintln!("sond pkg: cannot stage the library in {}: {e}", work_root.display());
        let _ = std::fs::remove_dir_all(&work_root);
        return ExitCode::FAILURE;
    }
    let code = pkg_build(sondc, &src_lib, &home, &work_root, &modules, &targets, out, include, jobs);
    let _ = std::fs::remove_dir_all(&work_root);
    code
}

/// Copies the tree `from` into `to` (created), files and directories, following links.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// The body of `sond pkg build`, over the staged copy `lib` of the library.
#[allow(clippy::too_many_arguments)]
fn pkg_build(
    sondc: &Path,
    lib: &Path,
    home: &Path,
    work_root: &Path,
    modules: &[String],
    targets: &[String],
    out: &Path,
    include: Option<PathBuf>,
    jobs: usize,
) -> ExitCode {

    let mut first_built: Vec<String> = Vec::new();
    for (ti, target) in targets.iter().enumerate() {
        let dir = out.join(target);
        let work = work_root.join("obj").join(target);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("sond pkg: cannot create {}: {e}", dir.display());
            return ExitCode::FAILURE;
        }
        if let Err(e) = std::fs::create_dir_all(&work) {
            eprintln!("sond pkg: cannot create {}: {e}", work.display());
            return ExitCode::FAILURE;
        }
        // What the compiler says names the staged copy: say the library path instead.
        let staged = format!("{}/", lib.display());
        let members = work.join("members");
        if let Err(e) = std::fs::create_dir_all(&members) {
            eprintln!("sond pkg: cannot create {}: {e}", members.display());
            return ExitCode::FAILURE;
        }
        let results = sondc::pkg::parallel_map(modules, jobs, |_, rel| {
            pkg_one(sondc, lib, home, rel, &dir, &members).map_err(|e| e.replace(&staged, ""))
        });
        let results = modules.iter().cloned().zip(results);
        let mut entries = Vec::new();
        let mut skipped = String::new();
        for (rel, r) in results {
            match r {
                Ok(e) => {
                    if ti == 0 {
                        first_built.push(rel);
                    }
                    entries.push(e);
                }
                Err(why) => skipped.push_str(&format!("{rel}.snd: {why}\n")),
            }
        }
        let manifest = sondc::pkg::render_manifest(target, &entries);
        if let Err(e) = std::fs::write(dir.join("MANIFEST"), manifest)
            .and_then(|_| std::fs::write(dir.join("SKIPPED"), &skipped))
        {
            eprintln!("sond pkg: cannot write the MANIFEST of {target}: {e}");
            return ExitCode::FAILURE;
        }
        println!(
            "sond pkg: {target}: {} built, {} skipped",
            entries.len(),
            skipped.lines().count()
        );
        if entries.is_empty() {
            eprintln!("sond pkg: no module compiled for {target}; see {}", dir.join("SKIPPED").display());
            return ExitCode::FAILURE;
        }
        // libsond.a: every object once, under a member name that keeps its path.
        let mut objs: Vec<PathBuf> = entries
            .iter()
            .map(|e| members.join(sondc::pkg::member_name(e.path.trim_end_matches(".o"))))
            .collect();
        objs.sort();
        let ar = env::var("SOND_AR").ok().filter(|a| !a.is_empty()).unwrap_or_else(|| "ar".into());
        match Command::new(&ar).arg("rcsD").arg(dir.join("libsond.a")).args(&objs).output() {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                eprintln!("sond pkg: {ar} failed on libsond.a: {}", first_line(&o));
                return ExitCode::FAILURE;
            }
            Err(e) => {
                eprintln!("sond pkg: cannot run {ar}: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    if let Some(inc) = include {
        for rel in &first_built {
            let src = lib.join(format!("{rel}.snd"));
            for (flag, ext) in [("--emit-c-header", "h"), ("--emit-header", "snd")] {
                let dst = inc.join(format!("{rel}.{ext}"));
                let o = Command::new(sondc)
                    .arg(&src)
                    .arg(flag)
                    .env(sondc::pkg::NO_PKG_ENV, "1")
                    .env("HOME", home)
                    .output();
                match o {
                    Ok(o) if o.status.success() => {
                        if let Err(e) = dst
                            .parent()
                            .map_or(Ok(()), std::fs::create_dir_all)
                            .and_then(|_| std::fs::write(&dst, &o.stdout))
                        {
                            eprintln!("sond pkg: cannot write {}: {e}", dst.display());
                            return ExitCode::FAILURE;
                        }
                    }
                    Ok(o) => {
                        eprintln!(
                            "sond pkg: {rel}.snd {flag} failed: {}",
                            String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or("")
                        );
                        return ExitCode::FAILURE;
                    }
                    Err(e) => {
                        eprintln!("sond pkg: cannot run {}: {e}", sondc.display());
                        return ExitCode::FAILURE;
                    }
                }
            }
        }
        println!("sond pkg: headers of {} modules in {}", first_built.len(), inc.display());
    }
    ExitCode::SUCCESS
}

/// The first line of what a failed command said, for SKIPPED.
fn first_line(o: &std::process::Output) -> String {
    let err = String::from_utf8_lossy(&o.stderr);
    let out = String::from_utf8_lossy(&o.stdout);
    err.lines().chain(out.lines()).find(|l| !l.trim().is_empty()).unwrap_or("failed, saying nothing").to_string()
}

/// Builds one module's object and meta into `dir`, with a copy of the object in `members` under
/// its member name in libsond.a.
fn pkg_one(
    sondc: &Path,
    lib: &Path,
    home: &Path,
    rel: &str,
    dir: &Path,
    members: &Path,
) -> Result<sondc::pkg::Entry, String> {
    let src = lib.join(format!("{rel}.snd"));
    let obj = dir.join(format!("{rel}.o"));
    let meta = dir.join(format!("{rel}.meta"));
    if let Some(p) = obj.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("cannot create {}: {e}", p.display()))?;
    }
    let sondc_cmd = |extra: &[&std::ffi::OsStr]| {
        let mut c = Command::new(sondc);
        c.arg(&src).args(extra).env(sondc::pkg::NO_PKG_ENV, "1").env("SONDC_JOBS", "1").env("HOME", home);
        c
    };
    let key = |when: &str| -> Result<String, String> {
        let o = sondc_cmd(&["--pkg-key".as_ref()]).output().map_err(|e| format!("cannot run sondc: {e}"))?;
        let k = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !o.status.success() || k.len() != 64 {
            return Err(format!("no key {when}: {}", first_line(&o)));
        }
        Ok(k)
    };
    let drop_outputs = || {
        let _ = std::fs::remove_file(&obj);
        let _ = std::fs::remove_file(&meta);
    };
    // The key is taken before and after the compile: a source that changed in between would
    // otherwise be listed with the key of a text the object was not compiled from.
    let before = key("before compiling")?;
    let o = sondc_cmd(&["--pkg-module".as_ref(), "-o".as_ref(), obj.as_os_str()])
        .output()
        .map_err(|e| format!("cannot run sondc: {e}"))?;
    if !o.status.success() || !obj.is_file() || !meta.is_file() {
        drop_outputs();
        return Err(first_line(&o));
    }
    if key("after compiling")? != before {
        drop_outputs();
        return Err("the module changed while it was compiled".into());
    }
    let bytes = std::fs::read(&obj).map_err(|e| format!("cannot read {}: {e}", obj.display()))?;
    let meta_bytes = std::fs::read(&meta).map_err(|e| format!("cannot read {}: {e}", meta.display()))?;
    std::fs::write(members.join(sondc::pkg::member_name(rel)), &bytes)
        .map_err(|e| format!("cannot stage {rel} for libsond.a: {e}"))?;
    Ok(sondc::pkg::Entry {
        key: before,
        sha256: sondc::sha256::hex(&sondc::sha256::sha256(&bytes)),
        meta_sha256: sondc::sha256::hex(&sondc::sha256::sha256(&meta_bytes)),
        path: format!("{rel}.o"),
    })
}

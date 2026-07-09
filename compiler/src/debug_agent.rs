// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! The RFC-0016 debug agent, written in Sond.
//!
//! In a `--debug` build the driver appends [`SOURCE`] to the program after include resolution, and
//! codegen stamps a `call __dbg_step(line)` before every statement. The agent is a self-hosted step
//! debugger served over a Unix socket: the instrumented program binds a listener at its socket path,
//! announces it on stderr, and serves one-byte commands over the connection. The path is
//! `SOND_DEBUG_SOCK` when set, else `<prog>.dbg.sock` in the working directory when that directory
//! is private (mode 0700), else the same name under `$XDG_RUNTIME_DIR`; with none of them the
//! program runs without a socket. With `SOND_DEBUG_WAIT=1` the program pauses at entry until a client attaches;
//! otherwise it runs, and a client that connects later is served from the next statement on:
//!
//! - `s` : single-step, stop at the next statement
//! - `c` : continue, run free
//! - `g<line>\n` : run until the given source line
//! - `q` : detach and run free
//!
//! Each stop is reported to the client as `L<line>\n`. The agent uses only compiler builtins
//! (`syscall` / `poke*` / `peek*`), because it is appended after include resolution and so cannot
//! pull in the standard library. Codegen excludes the whole `__dbg_` namespace from instrumentation,
//! so the agent never re-enters its own checkpoint.

/// The debug agent's Sond source. Appended verbatim to a `--debug` program by the driver.
pub const SOURCE: &str = r#"
// ---- RFC-0016 self-hosted step debugger (Sond) ----
let __dbg_hello = "sond-dbg: waiting for a client on "
let __dbg_listening = "sond-dbg: listening on "
let __dbg_noplace = "sond-dbg: no private place for the debug socket (the working directory is not private to this user and XDG_RUNTIME_DIR is not set); set SOND_DEBUG_SOCK to a path\n"
let __dbg_env_sock = "SOND_DEBUG_SOCK"
let __dbg_env_wait = "SOND_DEBUG_WAIT"
let __dbg_env_run = "XDG_RUNTIME_DIR"
let __dbg_suffix = ".dbg.sock"
let __dbg_slash = "/"
let __dbg_dot = "."
// The socket path, chosen at the first checkpoint. A sockaddr_un path holds at most 107 bytes and
// its NUL, so the 128 bytes here always end in a NUL.
let __dbg_path: i64[16] = {0}
// The listening socket while no client is attached and the program did not wait for one; -1 once
// a client is accepted (or when the program waited, or bound nothing).
let mut __dbg_listen = 0 - 1
// Checkpoints seen while listening: accept is polled on one in 256, not on every statement.
let mut __dbg_tick = 0

// Client connection; -1 when there is no live client.
let mut __dbg_fd = 0 - 1
// 0 until the listener has been set up once. The socket is bound exactly once, at the first
// checkpoint; after a detach or a client disconnect it is NOT rebound (the program just runs free),
// so this is what gates attachment, not `__dbg_fd < 0` (which also holds once a client leaves).
let mut __dbg_started = 0
// Stop policy: 0 = run free, 1 = single-step, 2 = run-to (stop only when the line equals
// __dbg_target). In step mode the stop is also gated on call depth (see __dbg_step_depth), which is
// how step-over and step-out differ from step-in.
let mut __dbg_mode = 1
let mut __dbg_target = 0
// Call depth, maintained by the __dbg_enter / __dbg_exit callouts the --debug codegen emits at every
// function's entry and exit. A step stops only when the depth is at or below __dbg_step_depth, so:
// step-in sets a sentinel above any real depth (stop anywhere), step-over sets the current depth
// (skip INTO deeper calls, stop when control returns), step-out sets depth - 1 (stop only after the
// current frame returns). It starts high so the very first checkpoint (entry) always pauses.
let mut __dbg_depth = 0
let mut __dbg_step_depth = 1000000000
// The debuggee's current frame base (%rbp), handed to the checkpoint by codegen. Locals live at
// negative offsets from it; the saved caller frame is at [frame] and the return address at [frame+8].
let mut __dbg_frame = 0

fn __dbg_enter() { __dbg_depth = __dbg_depth + 1 }
fn __dbg_exit() { __dbg_depth = __dbg_depth - 1 }
// Breakpoint set: source lines that always stop, whatever the mode (so `continue` runs to the next
// one). A writable `.data` array; slot value 0 means empty (line 0 never occurs). Indexed with raw
// peek64/poke64, so there is no array-bounds obligation on the prover.
let __dbg_bp: i64[64] = {0}

// Length of a NUL-terminated string at `s` (bounded, so a missing NUL cannot loop forever).
fn __dbg_strlen(s: i64) -> (r: i64) {
    let mut i = 0
    for i < 65536 {
        if peek8(s + i) == 0 { return i }
        i = i + 1
    }
    65536
}

// Write a NUL-terminated string to a file descriptor.
fn __dbg_puts(fd: i64, s: i64) {
    syscall(1, fd, s, __dbg_strlen(s))
}

// Write the decimal form of a non-negative integer to `fd`, followed by a newline.
fn __dbg_emit_int(fd: i64, n: i64) {
    let buf: i64[4]
    let mut v = n
    if v < 0 { v = 0 }
    let mut pos = 31
    poke8(buf + pos, 10)
    pos = pos - 1
    let mut more = 1
    for more == 1 {
        poke8(buf + pos, 48 + v % 10)
        pos = pos - 1
        v = v / 10
        if v == 0 { more = 0 }
    }
    let start = pos + 1
    syscall(1, fd, buf + start, 32 - start)
}

// Parse a decimal integer from buf[off..n], stopping at the first non-digit.
fn __dbg_parse_int(buf: i64, off: i64, n: i64) -> (r: i64) {
    let mut i = off
    let mut acc = 0
    for i < n {
        let c = peek8(buf + i)
        if c < 48 { return acc }
        if c > 57 { return acc }
        acc = acc * 10 + c - 48
        i = i + 1
    }
    acc
}

// Parse a possibly-negative decimal integer from buf[off..n] (a leading '-' negates). Local offsets
// are negative, so the examine command needs signed input.
fn __dbg_parse_signed(buf: i64, off: i64, n: i64) -> (r: i64) {
    if peek8(buf + off) == 45 { return 0 - __dbg_parse_int(buf, off + 1, n) }
    __dbg_parse_int(buf, off, n)
}

// Write a possibly-negative integer to `fd`: a '-' then the magnitude (values can be negative).
fn __dbg_emit_signed(fd: i64, n: i64) {
    if n < 0 {
        let m: i64[1]
        poke8(m, 45)
        syscall(1, fd, m, 1)
        __dbg_emit_int(fd, 0 - n)
        return
    }
    __dbg_emit_int(fd, n)
}

// Find the symbol-table function record whose line span contains `line`; returns its index, or -1.
// The symbol table (__dbg_nfuncs / __dbg_fn / __dbg_loc / __dbg_names) is synthesized by the compiler
// in a --debug build and read here raw. __dbg_fn is 4 words per function: lo, hi, local_start, count.
fn __dbg_find_fn(line: i64) -> (r: i64) {
    let mut fi = 0
    for fi < __dbg_nfuncs {
        let lo = peek64(__dbg_fn + fi * 32)
        let hi = peek64(__dbg_fn + fi * 32 + 8)
        if line >= lo {
            if line <= hi { return fi }
        }
        fi = fi + 1
    }
    0 - 1
}

// Send the name bytes of local `k` (__dbg_loc is 3 words per local: offset, name_start, name_len).
fn __dbg_send_name(k: i64) {
    let ns = peek64(__dbg_loc + k * 24 + 8)
    let nl = peek64(__dbg_loc + k * 24 + 16)
    syscall(1, __dbg_fd, __dbg_names + ns, nl)
}

// Dump every named local of the function at `line` as `K<name>=<value>\n` lines, terminated by
// `.\n`, so the client knows the list is complete. Values are read from the live frame.
fn __dbg_locals(line: i64) {
    let fi = __dbg_find_fn(line)
    if fi >= 0 {
        let start = peek64(__dbg_fn + fi * 32 + 16)
        let count = peek64(__dbg_fn + fi * 32 + 24)
        let mut k = start
        let last = start + count
        for k < last {
            let head: i64[1]
            poke8(head, 75)
            syscall(1, __dbg_fd, head, 1)
            __dbg_send_name(k)
            let eq: i64[1]
            poke8(eq, 61)
            syscall(1, __dbg_fd, eq, 1)
            __dbg_emit_signed(__dbg_fd, peek64(__dbg_frame + peek64(__dbg_loc + k * 24)))
            k = k + 1
        }
    }
    let dot: i64[2]
    poke8(dot, 46)
    poke8(dot + 1, 10)
    syscall(1, __dbg_fd, dot, 2)
}

// Does the requested name buf[off..off+len] equal local k's name?
fn __dbg_name_eq(buf: i64, off: i64, len: i64, k: i64) -> (r: i64) {
    let nl = peek64(__dbg_loc + k * 24 + 16)
    if nl != len { return 0 }
    let ns = peek64(__dbg_loc + k * 24 + 8)
    let mut i = 0
    for i < len {
        if peek8(buf + off + i) != peek8(__dbg_names + ns + i) { return 0 }
        i = i + 1
    }
    1
}

// Inspect a single named local: reply `V<value>\n` if found at this line, else `E\n`. The name is
// buf[1..], up to the first byte that is not a name character (so a trailing newline stops it).
fn __dbg_inspect(line: i64, buf: i64, n: i64) {
    let mut reqlen = 0
    for 1 + reqlen < n {
        if peek8(buf + 1 + reqlen) <= 32 { return __dbg_inspect_found(line, buf, reqlen) }
        reqlen = reqlen + 1
    }
    __dbg_inspect_found(line, buf, reqlen)
}

fn __dbg_inspect_found(line: i64, buf: i64, reqlen: i64) {
    let fi = __dbg_find_fn(line)
    if fi >= 0 {
        let start = peek64(__dbg_fn + fi * 32 + 16)
        let last = start + peek64(__dbg_fn + fi * 32 + 24)
        let mut k = start
        for k < last {
            if __dbg_name_eq(buf, 1, reqlen, k) == 1 {
                let v: i64[1]
                poke8(v, 86)
                syscall(1, __dbg_fd, v, 1)
                __dbg_emit_signed(__dbg_fd, peek64(__dbg_frame + peek64(__dbg_loc + k * 24)))
                return
            }
            k = k + 1
        }
    }
    let e: i64[2]
    poke8(e, 69)
    poke8(e + 1, 10)
    syscall(1, __dbg_fd, e, 2)
}

// Walk the saved-rbp chain from the current frame, sending each return address as `T<addr>\n`, so
// the client can render a backtrace. Bounded, and stops if the chain is not strictly ascending (the
// stack grows downward, so each caller frame sits at a higher address than its callee).
fn __dbg_backtrace() {
    let mut fp = __dbg_frame
    let mut n = 0
    for n < 256 {
        if fp == 0 { return }
        let t: i64[1]
        poke8(t, 84)
        syscall(1, __dbg_fd, t, 1)
        __dbg_emit_int(__dbg_fd, peek64(fp + 8))
        let next = peek64(ptr_from_int(fp))
        if next <= fp { return }
        fp = next
        n = n + 1
    }
}

// Fill a sockaddr_un at `addr` from the NUL-terminated path at `src`:
// { u16 sun_family = AF_UNIX(1); char sun_path[108] }. Returns the addrlen.
fn __dbg_fill_addr(addr: i64, src: i64) -> (r: i64) {
    poke16(ptr_from_int(addr), 1)
    let mut i = 0
    for i < 108 {
        let c = peek8(src + i)
        poke8(addr + 2 + i, c)
        if c == 0 { return 2 + i + 1 }
        i = i + 1
    }
    2 + 108
}

// The value of the environment variable `name` (a NUL-terminated name), as the address of its
// NUL-terminated text, or 0 when it is not set.
fn __dbg_getenv(name: i64) -> (r: i64) {
    let n = __dbg_strlen(name)
    let mut i = 0
    for i < 1000000 {
        let e = envp(i)
        if e == 0 { return 0 }
        if __dbg_is_entry_of(e, name, n) == 1 { return e + n + 1 }
        i = i + 1
    }
    0
}

// Is the environment entry at `e` ("KEY=VALUE") the one for the `n`-byte name at `name`?
fn __dbg_is_entry_of(e: i64, name: i64, n: i64) -> (r: i64) {
    let mut k = 0
    for k < n {
        if peek8(e + k) != peek8(name + k) { return 0 }
        k = k + 1
    }
    if peek8(e + n) != 61 { return 0 }
    1
}

// Append the NUL-terminated text at `s` to the socket path from byte `at`. Returns the new end, or
// -1 when the path would not fit a sockaddr_un (or `at` is already -1).
fn __dbg_append(at: i64, s: i64) -> (r: i64) {
    if at < 0 { return 0 - 1 }
    let mut pos = at
    let mut i = 0
    for i < 4096 {
        let c = peek8(s + i)
        if c == 0 {
            poke8(__dbg_path + pos, 0)
            return pos
        }
        if pos >= 107 { return 0 - 1 }
        poke8(__dbg_path + pos, c)
        pos = pos + 1
        i = i + 1
    }
    0 - 1
}

// The program's name: what follows the last `/` of argv[0].
fn __dbg_prog() -> (r: i64) {
    let a = argv(0)
    let mut base = a
    let mut i = 0
    for i < 4096 {
        let c = peek8(a + i)
        if c == 0 { return base }
        if c == 47 { base = a + i + 1 }
        i = i + 1
    }
    base
}

// Is the working directory private: owned by this user, with no access for the group or others?
// stat(2) on x86-64 Linux puts st_mode at byte 24 and st_uid at byte 28.
fn __dbg_cwd_private() -> (r: i64) {
    let st: i64[18]
    if syscall(4, __dbg_dot, st, 0) != 0 { return 0 }
    if (peek32(st + 24) & 63) != 0 { return 0 }
    if peek32(st + 28) != syscall(102, 0, 0, 0) { return 0 }
    1
}

// Writes the socket path into __dbg_path: SOND_DEBUG_SOCK when set; else `<prog>.dbg.sock` in the
// working directory when it is private; else the same name under $XDG_RUNTIME_DIR. Returns the
// path's length, or -1 when there is no private place (or the path is too long).
fn __dbg_choose_path() -> (r: i64) {
    let named = __dbg_getenv(__dbg_env_sock)
    if named != 0 {
        if peek8(ptr_from_int(named)) != 0 { return __dbg_append(0, named) }
    }
    if __dbg_cwd_private() == 1 {
        return __dbg_append(__dbg_append(0, __dbg_prog()), __dbg_suffix)
    }
    let run = __dbg_getenv(__dbg_env_run)
    if run == 0 { return 0 - 1 }
    if peek8(ptr_from_int(run)) == 0 { return 0 - 1 }
    let dir = __dbg_append(__dbg_append(0, run), __dbg_slash)
    __dbg_append(__dbg_append(dir, __dbg_prog()), __dbg_suffix)
}

// Is SOND_DEBUG_WAIT exactly `1`?
fn __dbg_wants_wait() -> (r: i64) {
    let w = __dbg_getenv(__dbg_env_wait)
    if w == 0 { return 0 }
    if peek8(ptr_from_int(w)) != 49 { return 0 }
    if peek8(w + 1) != 0 { return 0 }
    1
}

// On the first checkpoint, bind a listening Unix socket at the chosen path and announce it. With
// SOND_DEBUG_WAIT=1 block until a client attaches; otherwise keep the listener non-blocking and
// let `__dbg_poll` accept a client later. One client is enough, so the listener is closed once
// accepted; it is bound exactly once.
fn __dbg_ensure_attached() {
    if __dbg_started == 0 {
        __dbg_started = 1
        if __dbg_choose_path() < 0 {
            __dbg_puts(2, __dbg_noplace)
            return
        }
        let wait = __dbg_wants_wait()
        // SOCK_STREAM (1), plus SOCK_NONBLOCK (2048) when the program does not wait.
        let mut kind = 1
        if wait == 0 { kind = 2049 }
        let s = syscall(41, 1, kind, 0)
        let addr: i64[16]
        let alen = __dbg_fill_addr(addr, __dbg_path)
        syscall(87, __dbg_path, 0, 0)
        syscall(49, s, addr, alen)
        syscall(50, s, 1, 0)
        if wait == 1 { __dbg_puts(2, __dbg_hello) } else { __dbg_puts(2, __dbg_listening) }
        __dbg_puts(2, __dbg_path)
        let nl: i64[1]
        poke8(nl, 10)
        syscall(1, 2, nl, 1)
        if wait == 1 {
            __dbg_fd = syscall(43, s, 0, 0)
            syscall(3, s, 0, 0)
        } else {
            __dbg_listen = s
        }
    }
}

// While listening without a client, try to accept one every 256 checkpoints (the first included).
// A client accepted here stops the program at the next statement, as if it had been waiting.
fn __dbg_poll() {
    if __dbg_listen >= 0 {
        if (__dbg_tick & 255) == 0 {
            let c = syscall(43, __dbg_listen, 0, 0)
            if c >= 0 {
                __dbg_fd = c
                syscall(3, __dbg_listen, 0, 0)
                __dbg_listen = 0 - 1
                __dbg_mode = 1
                __dbg_step_depth = 1000000000
            }
        }
        __dbg_tick = __dbg_tick + 1
    }
}

// Is `line` an active breakpoint? Scans all 64 slots (a bounded, tiny set).
fn __dbg_bp_has(line: i64) -> (r: i64) {
    let mut i = 0
    for i < 64 {
        if peek64(__dbg_bp + i * 8) == line { return 1 }
        i = i + 1
    }
    0
}

// Add `line` to the breakpoint set (no-op if already present or the set is full).
fn __dbg_bp_add(line: i64) {
    if __dbg_bp_has(line) == 0 {
        let mut i = 0
        for i < 64 {
            if peek64(__dbg_bp + i * 8) == 0 {
                poke64(__dbg_bp + i * 8, line)
                return
            }
            i = i + 1
        }
    }
}

// Remove `line` from the breakpoint set (clears every slot that holds it).
fn __dbg_bp_del(line: i64) {
    let mut i = 0
    for i < 64 {
        if peek64(__dbg_bp + i * 8) == line { poke64(__dbg_bp + i * 8, 0) }
        i = i + 1
    }
}

fn __dbg_should_stop(line: i64) -> (r: i64) {
    if __dbg_mode == 1 {
        if __dbg_depth <= __dbg_step_depth { return 1 }
    }
    if __dbg_bp_has(line) == 1 { return 1 }
    if __dbg_mode == 2 {
        if line == __dbg_target { return 1 }
    }
    0
}

// Report the stop as `L<line>\n`, then read commands until one resumes execution.
fn __dbg_interact(line: i64) {
    let ev: i64[1]
    poke8(ev, 76)
    syscall(1, __dbg_fd, ev, 1)
    __dbg_emit_int(__dbg_fd, line)
    let buf: i64[8]
    let mut waiting = 1
    for waiting == 1 {
        let n = syscall(0, __dbg_fd, buf, 64)
        if n < 1 {
            __dbg_mode = 0
            __dbg_fd = 0 - 1
            return
        }
        let c = peek8(buf)
        if c == 115 { __dbg_mode = 1  __dbg_step_depth = 1000000000  waiting = 0 }
        if c == 110 { __dbg_mode = 1  __dbg_step_depth = __dbg_depth  waiting = 0 }
        if c == 111 { __dbg_mode = 1  __dbg_step_depth = __dbg_depth - 1  waiting = 0 }
        if c == 99  { __dbg_mode = 0  waiting = 0 }
        if c == 103 {
            __dbg_target = __dbg_parse_int(buf, 1, n)
            __dbg_mode = 2
            waiting = 0
        }
        if c == 98 {
            let bp = __dbg_parse_int(buf, 1, n)
            __dbg_bp_add(bp)
            let ack: i64[1]
            poke8(ack, 66)
            syscall(1, __dbg_fd, ack, 1)
            __dbg_emit_int(__dbg_fd, bp)
        }
        if c == 100 {
            let bp = __dbg_parse_int(buf, 1, n)
            __dbg_bp_del(bp)
            let ack: i64[1]
            poke8(ack, 68)
            syscall(1, __dbg_fd, ack, 1)
            __dbg_emit_int(__dbg_fd, bp)
        }
        if c == 120 {
            let off = __dbg_parse_signed(buf, 1, n)
            let v: i64[1]
            poke8(v, 86)
            syscall(1, __dbg_fd, v, 1)
            __dbg_emit_signed(__dbg_fd, peek64(__dbg_frame + off))
        }
        if c == 116 { __dbg_backtrace() }
        if c == 108 { __dbg_locals(line) }
        if c == 105 { __dbg_inspect(line, buf, n) }
        if c == 113 {
            syscall(3, __dbg_fd, 0, 0)
            __dbg_fd = 0 - 1
            __dbg_mode = 0
            waiting = 0
        }
    }
}

pub fn __dbg_step(line: i64, frame: i64) {
    __dbg_frame = frame
    __dbg_ensure_attached()
    if __dbg_fd < 0 { __dbg_poll() }
    if __dbg_fd >= 0 {
        if __dbg_should_stop(line) == 1 {
            __dbg_interact(line)
        }
    }
}
"#;

#[cfg(test)]
mod tests {
    use super::SOURCE;
    use crate::codegen::emit_program_debug_g;
    use crate::lexer::tokenize_located;
    use crate::parser::Parser;
    use crate::verify::verify_with_globals;

    // The agent is Sond, so it must survive the same pipeline as any program: parse, PROVE its
    // contracts, and lower to code. This is what actually breaks if a prover or codegen change stops
    // accepting the agent (its raw poke/peek buffers, its global mutation, its socket syscalls).
    #[test]
    fn the_debug_agent_parses_verifies_and_lowers() {
        // A trivial host program plus the agent, exactly as the --debug driver assembles them.
        let program = format!("fn main() -> i64 {{ let x = 1\nx }}\n{SOURCE}");

        let (toks, lines, _) = tokenize_located(&program);
        let mut p = Parser::with_lines(toks, lines);
        let funcs = p.parse_program();
        let mut globals = p.take_globals();
        let structs = p.take_structs();
        // The agent references the RFC-0016 §3.3 symbol-table globals, which the --debug driver
        // synthesizes from the program's functions; add them here just as the driver does.
        globals.extend(crate::debug_symtab::build_symtab_globals(&funcs));

        // The agent declares its state as module globals and its logic as `__dbg_*` functions.
        assert!(
            globals.iter().any(|g| g.name == "__dbg_mode"),
            "the agent's stop-policy state is a global"
        );
        assert!(
            funcs.iter().any(|f| f.name == "__dbg_step"),
            "the checkpoint entry point is present"
        );
        // The breakpoint set is a writable global array, and membership drives `continue`.
        assert!(
            globals
                .iter()
                .any(|g| g.name == "__dbg_bp" && g.array_len.is_some()),
            "breakpoints are held in a global array"
        );
        assert!(
            funcs.iter().any(|f| f.name == "__dbg_bp_has"),
            "the breakpoint membership test is present"
        );
        // Named inspection reads the synthesized symbol table.
        assert!(
            funcs.iter().any(|f| f.name == "__dbg_locals"),
            "the named-locals dump is present"
        );
        assert!(
            globals.iter().any(|g| g.name == "__dbg_names"),
            "the symbol table's name blob is in scope for the agent"
        );

        // The prover must accept the agent: its buffers use raw poke/peek (no bounds obligation) and
        // it mutates only its own `let mut` globals.
        verify_with_globals(&funcs, &globals).expect("the debug agent must verify");

        // And it must lower without panicking, emitting the checkpoint the codegen calls into.
        let asm = emit_program_debug_g(&globals, &structs, &funcs);
        assert!(
            asm.contains("__dbg_step"),
            "the agent is lowered into the program"
        );
    }
}

// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Jhon Magdalena Vila and the Sond contributors
//
//! Codegen for the runtime support routines emitted alongside the program:
//! the integer-printing helpers, the serial (COM1) helpers, and the read-only
//! string data.

use super::Codegen;

impl Codegen {
    /// Emits the `sond_print_int` runtime helper (ELF targets): converts the
    /// non-negative integer in `%rdi` to decimal ASCII and writes it to fd 1.
    pub(crate) fn emit_print_int_helper(&mut self) {
        if !self.uses_print_int {
            return;
        }
        for line in [
            ".text",
            "sond_print_int:",
            "    pushq %rbp",
            "    movq %rsp, %rbp",
            "    subq $32, %rsp",
            "    movq %rdi, %rax", // value
            "    movq %rbp, %rsi", // rsi = one past the (downward) buffer
            "    movq $10, %rcx",  // divisor
            "    testq %rax, %rax",
            "    jnz .Lpi_loop",
            "    decq %rsi", // value == 0 -> emit '0'
            "    movb $48, (%rsi)",
            "    jmp .Lpi_write",
            ".Lpi_loop:",
            "    testq %rax, %rax",
            "    jz .Lpi_write",
            "    xorq %rdx, %rdx",
            "    divq %rcx",     // rax /= 10, rdx = remainder
            "    addb $48, %dl", // digit -> ASCII
            "    decq %rsi",
            "    movb %dl, (%rsi)",
            "    jmp .Lpi_loop",
            ".Lpi_write:",
            "    movq %rbp, %rdx",
            "    subq %rsi, %rdx", // rdx = number of digits
            "    movq $1, %rax",   // sys_write
            "    movq $1, %rdi",   // fd = stdout
            "    syscall",         // rsi already points at the first digit
            "    movq %rbp, %rsp",
            "    popq %rbp",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// Emits `sond_print_int_signed` (ELF targets): prints the SIGNED integer in `%rdi`
    /// in decimal. A negative value gets a leading `-` and its magnitude; the magnitude is
    /// computed with `negq` then printed unsigned, which is correct even for i64::MIN
    /// (whose `negq` is itself, and whose unsigned reading equals |MIN|). Non-negative
    /// values print as usual. This is the type-aware counterpart to `sond_print_int`
    /// (used for unsigned types), so a computed `-5` shows `-5`, not `18446744073709551611`.
    pub(crate) fn emit_print_int_signed_helper(&mut self) {
        if !self.uses_print_int_signed {
            return;
        }
        for line in [
            ".text",
            "sond_print_int_signed:",
            "    pushq %rbp",
            "    movq %rsp, %rbp",
            "    subq $32, %rsp",
            "    movq %rdi, %rax", // value
            "    movq %rbp, %rsi", // rsi = one past the (downward) buffer
            "    movq $10, %rcx",  // divisor
            "    xorq %r8, %r8",   // r8 = negative flag (0 = non-negative)
            "    testq %rax, %rax",
            "    jns .Lpis_mag", // >= 0 -> print magnitude directly
            "    movq $1, %r8",  // negative: remember the sign
            "    negq %rax",     // magnitude (MIN -> MIN; its unsigned reading is |MIN|)
            ".Lpis_mag:",
            "    testq %rax, %rax",
            "    jnz .Lpis_loop",
            "    decq %rsi", // value == 0 -> emit '0'
            "    movb $48, (%rsi)",
            "    jmp .Lpis_sign",
            ".Lpis_loop:",
            "    testq %rax, %rax",
            "    jz .Lpis_sign",
            "    xorq %rdx, %rdx",
            "    divq %rcx", // rax /= 10 (unsigned on the magnitude), rdx = remainder
            "    addb $48, %dl", // digit -> ASCII
            "    decq %rsi",
            "    movb %dl, (%rsi)",
            "    jmp .Lpis_loop",
            ".Lpis_sign:",
            "    testq %r8, %r8",
            "    jz .Lpis_write",
            "    decq %rsi", // prepend '-'
            "    movb $45, (%rsi)",
            ".Lpis_write:",
            "    movq %rbp, %rdx",
            "    subq %rsi, %rdx", // rdx = number of characters
            "    movq $1, %rax",   // sys_write
            "    movq $1, %rdi",   // fd = stdout
            "    syscall",         // rsi already points at the first character
            "    movq %rbp, %rsp",
            "    popq %rbp",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// Emits the `sond_print_int_uefi` helper: converts the non-negative integer
    /// in `%rdi` to a UTF-16 decimal string in the `sond_intbuf` scratch (filled
    /// backwards, NUL-terminated) and prints it via ConOut->OutputString.
    pub(crate) fn emit_print_int_uefi_helper(&mut self) {
        if !self.uses_print_int_uefi {
            return;
        }
        for line in [
            ".text",
            "sond_print_int_uefi:",
            "    pushq %rbp",
            "    movq %rsp, %rbp",
            "    subq $32, %rsp",
            "    movq %rdi, %rax",                 // value
            "    leaq sond_intbuf+46(%rip), %rsi", // rsi = &intbuf[23] (terminator)
            "    movw $0, (%rsi)",                 // CHAR16 NUL
            "    movq $10, %rcx",                  // divisor
            "    testq %rax, %rax",
            "    jnz .Lpiu_loop",
            "    subq $2, %rsi", // value == 0 -> emit '0'
            "    movw $48, (%rsi)",
            "    jmp .Lpiu_write",
            ".Lpiu_loop:",
            "    testq %rax, %rax",
            "    jz .Lpiu_write",
            "    xorq %rdx, %rdx",
            "    divq %rcx",      // rax /= 10, rdx = remainder
            "    addq $48, %rdx", // digit -> ASCII
            "    subq $2, %rsi",  // step one CHAR16 back
            "    movw %dx, (%rsi)",
            "    jmp .Lpiu_loop",
            ".Lpiu_write:",
            "    movq sond_systab(%rip), %rax",
            "    movq 64(%rax), %rcx", // arg1 = ConOut
            "    movq %rsi, %rdx",     // arg2 = &string (first digit)
            "    movq 8(%rcx), %rax",  // OutputString
            "    subq $32, %rsp",
            "    call *%rax",
            "    addq $32, %rsp",
            "    movq %rbp, %rsp",
            "    popq %rbp",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// Emits `sond_serial_putc` (byte in `%rdi`): polls the 16550 UART line-status
    /// register (0x3FD, bit 5 = transmit-holding empty) and writes the byte to the
    /// data register (0x3F8). Pure port I/O, no firmware, works after boot services.
    pub(crate) fn emit_serial_helper(&mut self) {
        if !self.uses_serial {
            return;
        }
        for line in [
            ".text",
            "sond_serial_putc:",
            "    movq %rdi, %rcx", // save the byte
            ".Lserw:",
            "    movw $0x3FD, %dx", // Line Status Register
            "    inb %dx, %al",
            "    testb $0x20, %al", // THR empty?
            "    jz .Lserw",
            "    movw $0x3F8, %dx", // data register
            "    movb %cl, %al",
            "    outb %al, %dx",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// Emits `sond_serial_int` (integer in `%rdi`): converts to decimal ASCII in
    /// the `sond_intbuf` scratch (filled backwards) and writes each digit to COM1
    /// via `sond_serial_putc`. The kernel's `print_int` after boot services.
    pub(crate) fn emit_serial_int_helper(&mut self) {
        if !self.uses_serial_int {
            return;
        }
        for line in [
            ".text",
            "sond_serial_int:",
            "    pushq %rbp",
            "    movq %rsp, %rbp",
            "    subq $32, %rsp",
            "    movq %rdi, %rax",                 // value
            "    leaq sond_intbuf+40(%rip), %rsi", // write ASCII backwards from here
            "    movq %rsi, %r8",                  // r8 = one-past-last-digit
            "    movq $10, %rcx",
            "    testq %rax, %rax",
            "    jnz .Lsi_loop",
            "    decq %rsi", // value == 0 -> single '0'
            "    movb $48, (%rsi)",
            "    jmp .Lsi_emit",
            ".Lsi_loop:",
            "    testq %rax, %rax",
            "    jz .Lsi_emit",
            "    xorq %rdx, %rdx",
            "    divq %rcx",
            "    addb $48, %dl",
            "    decq %rsi",
            "    movb %dl, (%rsi)",
            "    jmp .Lsi_loop",
            ".Lsi_emit:", // write bytes [rsi, r8) to COM1
            "    cmpq %r8, %rsi",
            "    jae .Lsi_done",
            "    movzbq (%rsi), %rdi",
            "    incq %rsi",
            "    call sond_serial_putc", // preserves %rsi and %r8
            "    jmp .Lsi_emit",
            ".Lsi_done:",
            "    movq %rbp, %rsp",
            "    popq %rbp",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// Emits the post-ExitBootServices heap: `sond_heap_init` seeds a bump
    /// allocator from the captured UEFI memory map (the largest EfiConventionalMemory
    /// region above 1 MiB, free RAM the firmware wasn't using, so it can't clobber
    /// our image, stack, or the map buffer), and `sond_alloc_bump` serves from it.
    /// This is what lets `alloc` (hence virtio-net, TCP and SSH) keep working once
    /// the firmware (AllocatePool) is gone: the kernel owns memory now.
    /// The reservation behind `let ar: i32[n]`: `%rdi` bytes from the calling thread's arena,
    /// address in `%rax`. Same three-word control block (`%r15`) and same bump discipline as the
    /// standard library's `heap_alloc`, deliberately: a program that uses both shares one arena
    /// instead of running two that each think they own the space.
    ///
    /// Emitted only when a declaration actually needs it. The pages come from a fresh anonymous
    /// mapping, so the storage is ZEROED, which is what every other declaration in the language
    /// promises. There is no free: the arena grows and the OS reclaims it at exit.
    pub(crate) fn emit_view_alloc_helper(&mut self) {
        if !self.uses_view_alloc {
            return;
        }
        for line in [
            ".text",
            "sond_view_alloc:",
            // Nothing asked for, nothing handed out. Without this a negative length walked the
            // bump cursor BACKWARDS and the crash landed on the next view declared, not on the
            // bad one: a report pointing at healthy code. `test` sets the flags without touching
            // the register, so the request survives for the arithmetic below.
            "    testq %rdi, %rdi",
            "    jle .Lva_empty",
            "    addq $7, %rdi", // round the request up to the 8-byte grain
            "    andq $-8, %rdi",
            "    movq (%r15), %rax", // next free byte
            "    movq %rax, %rcx",
            "    addq %rdi, %rcx",    // where this request would end
            "    cmpq 8(%r15), %rcx", // does it fit in the current block?
            "    jbe .Lva_fit",
            // Grow: map a fresh block, at least 16 MiB, at least the request.
            "    movq %rdi, %rsi",
            "    cmpq $16777216, %rsi",
            "    jae .Lva_size",
            "    movq $16777216, %rsi",
            ".Lva_size:",
            "    pushq %rdi",
            "    pushq %rsi",
            "    movq $9, %rax",   // SYS_mmap
            "    xorq %rdi, %rdi", // let the kernel choose the address
            "    movq $3, %rdx",   // PROT_READ|PROT_WRITE
            "    movq $34, %r10",  // MAP_PRIVATE|MAP_ANONYMOUS
            "    movq $-1, %r8",   // no file
            "    xorq %r9, %r9",   // offset 0
            "    syscall",
            "    popq %rsi",
            "    popq %rdi",
            "    movq %rax, (%r15)", // the block starts here
            "    addq %rax, %rsi",
            "    movq %rsi, 8(%r15)", // and ends here
            "    movq (%r15), %rax",
            "    movq %rax, %rcx",
            "    addq %rdi, %rcx",
            ".Lva_fit:",
            "    movq %rcx, (%r15)", // hand out the old cursor, park the new one
            "    addq %rdi, 16(%r15)", // and count it, so `heap_used` sees this too
            "    ret",
            ".Lva_empty:",
            "    movq (%r15), %rax", // an empty view still has an address: the current cursor
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// The named-arena allocator behind `arena NAME { .. }` and `alloc(NAME, n)` (RFC-0013 step 2).
    /// An arena's control block is two words, `[next_free, block_end]`, in its frame. Each block it
    /// maps is `size` bytes plus one trailer page; the trailer at the block's end holds the end of
    /// the block mapped before it and this block's size, so the release can walk the chain and
    /// unmap every block without a second allocator. The first block is 4 MiB and later ones 16 MiB,
    /// as with `heap_alloc`. The arena's memory is never shared with the thread arena behind
    /// `heap_alloc`, so releasing an arena cannot reclaim anything the heap handed out.
    ///
    /// Emitted only when an arena is used. Calls: `sond_arena_alloc(%rdi = block, %rsi = bytes)`
    /// returns the address in `%rax`; `sond_arena_release(%rdi = block)` unmaps the whole arena.
    pub(crate) fn emit_arena_helpers(&mut self) {
        if !self.uses_arena {
            return;
        }
        for line in [
            ".text",
            "sond_arena_alloc:",
            // Every request is at least one word, so an empty reservation still has an address.
            "    cmpq $8, %rsi",
            "    jge .Laa_size",
            "    movq $8, %rsi",
            ".Laa_size:",
            "    addq $7, %rsi",
            "    andq $-8, %rsi",
            "    movq (%rdi), %rax",    // next free byte
            "    leaq (%rax,%rsi), %rcx", // where this request would end
            "    cmpq 8(%rdi), %rcx",   // does it fit in the current block?
            "    jbe .Laa_fit",
            "    pushq %rdi",
            "    pushq %rsi",
            "    call sond_arena_grow", // rdi = block, rsi = the request
            "    popq %rsi",
            "    popq %rdi",
            "    movq (%rdi), %rax",
            ".Laa_fit:",
            "    leaq (%rax,%rsi), %rcx",
            "    movq %rcx, (%rdi)", // park the new cursor
            "    ret",
            "sond_arena_grow:",
            "    pushq %rbx",
            "    pushq %r12",
            "    pushq %r13",
            "    movq %rdi, %rbx",
            "    movq %rsi, %r13",          // need
            "    movq $4194304, %r12",      // the first block: 4 MiB
            "    cmpq $0, 8(%rbx)",         // no block yet?
            "    je .Lag_first",
            "    movq $16777216, %r12",     // a later block: 16 MiB
            ".Lag_first:",
            "    cmpq %r12, %r13",
            "    jae .Lag_size",
            "    movq %r12, %r13",          // size = max(need, block)
            ".Lag_size:",
            "    addq $4095, %r13",
            "    andq $-4096, %r13",        // whole pages
            "    leaq 4096(%r13), %rsi",    // the block plus its trailer page
            "    xorq %rdi, %rdi",          // let the kernel choose the address
            "    movq $3, %rdx",            // PROT_READ|PROT_WRITE
            "    movq $34, %r10",           // MAP_PRIVATE|MAP_ANONYMOUS
            "    movq $-1, %r8",            // no file
            "    xorq %r9, %r9",            // offset 0
            "    movq $9, %rax",            // SYS_mmap
            "    syscall",
            "    cmpq $-4095, %rax",
            "    jae .Lag_fail",
            "    leaq (%rax,%r13), %rdx",   // block_end: where the trailer lives
            "    movq 8(%rbx), %rcx",
            "    movq %rcx, (%rdx)",        // trailer: the block mapped before this one
            "    movq %r13, 8(%rdx)",       // trailer: this block's size
            "    movq %rax, (%rbx)",        // next free byte: the start of the block
            "    movq %rdx, 8(%rbx)",       // block end
            "    popq %r13",
            "    popq %r12",
            "    popq %rbx",
            "    ret",
            ".Lag_fail:",
            "    movq $60, %rax",           // exit(1): the address space is exhausted
            "    movq $1, %rdi",
            "    syscall",
            "sond_arena_release:",
            "    pushq %r12",
            "    pushq %r13",
            "    movq 8(%rdi), %r12",       // the newest block's trailer
            "    movq $0, (%rdi)",          // rewind: the arena is empty again
            "    movq $0, 8(%rdi)",
            ".Lar_loop:",
            "    testq %r12, %r12",
            "    jz .Lar_done",
            "    movq (%r12), %r13",        // the block mapped before this one
            "    movq 8(%r12), %rsi",       // its size
            "    movq %r12, %rdi",
            "    subq %rsi, %rdi",          // its base
            "    addq $4096, %rsi",         // the mapping includes the trailer page
            "    movq $11, %rax",           // SYS_munmap
            "    syscall",
            "    movq %r13, %r12",
            "    jmp .Lar_loop",
            ".Lar_done:",
            "    popq %r13",
            "    popq %r12",
            "    ret",
        ] {
            self.line(line);
        }
    }

    pub(crate) fn emit_heap_helpers(&mut self) {
        if !self.uses_heap {
            return;
        }
        for line in [
            ".text",
            // sond_heap_init(): scan the memory map, pick the biggest type-7 region.
            "sond_heap_init:",
            "    movq sond_mmap_buf(%rip), %rsi", // cur descriptor
            "    movq %rsi, %r10",
            "    addq sond_mmap_size(%rip), %r10", // one-past-end
            "    xorq %r8, %r8",                   // best_start
            "    xorq %r9, %r9",                   // best_len
            ".Lhi_loop:",
            "    cmpq %r10, %rsi",
            "    jae .Lhi_done",
            "    movl (%rsi), %eax", // Type (u32)
            "    cmpl $7, %eax",     // EfiConventionalMemory
            "    jne .Lhi_next",
            "    movq 8(%rsi), %rcx",   // PhysicalStart
            "    cmpq $0x100000, %rcx", // skip low memory (< 1 MiB)
            "    jb .Lhi_next",
            "    movq 24(%rsi), %rdx", // NumberOfPages
            "    shlq $12, %rdx",      // * 4096 -> bytes
            "    cmpq %r9, %rdx",
            "    jbe .Lhi_next",
            "    movq %rcx, %r8", // new best
            "    movq %rdx, %r9",
            ".Lhi_next:",
            "    addq sond_mmap_dsize(%rip), %rsi",
            "    jmp .Lhi_loop",
            ".Lhi_done:",
            "    movq %r8, %rax",
            "    addq %r9, %rax", // end = start + len
            "    movq %rax, sond_heap_end(%rip)",
            "    addq $15, %r8", // align start up to 16
            "    andq $-16, %r8",
            "    movq %r8, sond_heap_ptr(%rip)",
            "    movq $1, sond_ebs_done(%rip)",
            "    ret",
            // sond_alloc_bump(size in %rdi) -> ptr in %rax (0 on OOM).
            "sond_alloc_bump:",
            "    movq %rdi, %rcx",
            "    addq $15, %rcx", // round size up to 16
            "    andq $-16, %rcx",
            "    movq sond_heap_ptr(%rip), %rax", // ptr to return
            "    movq %rax, %rdx",
            "    addq %rcx, %rdx", // new cursor
            "    jc .Lab_oom",     // address overflow
            "    cmpq sond_heap_end(%rip), %rdx",
            "    ja .Lab_oom",
            "    movq %rdx, sond_heap_ptr(%rip)",
            "    ret",
            ".Lab_oom:",
            "    xorq %rax, %rax",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// Emits `sond_serial_str` (UTF-16 NUL-terminated string in `%rdi`): writes each
    /// unit's low byte to COM1 via `sond_serial_putc`. This is how `print` keeps
    /// working after ExitBootServices, when ConOut is dead, the same interned CHAR16
    /// string the firmware path uses, now going to the serial port instead.
    pub(crate) fn emit_serial_str_helper(&mut self) {
        if !self.uses_print_serial {
            return;
        }
        for line in [
            ".text",
            "sond_serial_str:",
            "    pushq %rbp",
            "    movq %rsp, %rbp",
            "    pushq %rbx",
            "    movq %rdi, %rbx", // cur CHAR16 ptr
            ".Lstr_loop:",
            "    movzwq (%rbx), %rax", // next CHAR16
            "    testq %rax, %rax",
            "    jz .Lstr_done",         // NUL terminator
            "    movzbq %al, %rdi",      // low byte -> arg
            "    call sond_serial_putc", // clobbers rax/rcx/rdx, preserves rbx
            "    addq $2, %rbx",
            "    jmp .Lstr_loop",
            ".Lstr_done:",
            "    popq %rbx",
            "    popq %rbp",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// Emits `sond_swtch(old_ctx_ptr in %rdi, new_ctx in %rsi)`: the cooperative
    /// context switch. Saves the six callee-saved registers and %rsp into
    /// *old_ctx_ptr, loads %rsp from new_ctx, restores its callee-saved registers,
    /// and returns, so control resumes wherever the new context last called swtch
    /// (or, for a freshly bootstrapped stack, at the return address planted above its
    /// six saved-register slots). The heart of a scheduler.
    pub(crate) fn emit_swtch_helper(&mut self) {
        if !self.uses_swtch {
            return;
        }
        for line in [
            ".text",
            "sond_swtch:",
            "    pushq %rbp",
            "    pushq %rbx",
            "    pushq %r12",
            "    pushq %r13",
            "    pushq %r14",
            "    pushq %r15",
            "    movq %rsp, (%rdi)", // *old_ctx_ptr = current rsp
            "    movq %rsi, %rsp",   // rsp = new_ctx
            "    popq %r15",
            "    popq %r14",
            "    popq %r13",
            "    popq %r12",
            "    popq %rbx",
            "    popq %rbp",
            "    ret",
        ] {
            self.line(line);
        }
    }

    /// Emits the string-literal data. On UEFI each string is UTF-16 (CHAR16),
    /// as ConOut expects; on the ELF targets it is raw bytes for `write`.
    pub(crate) fn emit_rodata(&mut self) {
        self.emit_vector_runtime();
        // Character literals: one 4-byte code point each, read-only and emitted once. The
        // reservation path would have rebuilt them on every call of the function they appear in.
        if !self.char_consts.is_empty() {
            let chars = std::mem::take(&mut self.char_consts);
            self.line(".section .rodata");
            self.line(".p2align 2");
            for (label, cps) in &chars {
                self.line(&format!("{label}:"));
                let vals: Vec<String> = cps.iter().map(|c| c.to_string()).collect();
                self.line(&format!("    .long {}", vals.join(", ")));
            }
        }
        // `f64` literals: 8-byte IEEE-754 doubles in read-only data, all targets.
        if !self.float_consts.is_empty() {
            let floats = std::mem::take(&mut self.float_consts);
            self.line(".section .rodata");
            // Declared, not assumed: these are 8-byte doubles, and a section that declares no
            // alignment records AddrAlign 1 and may start anywhere. See the note in emit_globals.
            self.line(".p2align 3");
            for (label, bits) in &floats {
                self.line(&format!("{label}:"));
                self.line(&format!("    .quad {bits}"));
            }
        }
        // --encrypt-strings (ELF, non-UEFI): the literals are stored encrypted in WRITABLE `.data`
        // and decrypted in place at runtime by `__sond_deobf_strings`. Emitted even when there are
        // no strings, because every function entry already calls the routine and its symbol must
        // exist. UEFI keeps its UTF-16 `.data` path below (encryption is not wired for it).
        if self.obf.encrypt_strings && !self.uefi {
            self.emit_encrypted_strings();
            return;
        }
        if self.strings.is_empty() {
            return;
        }
        let strings = std::mem::take(&mut self.strings);
        if self.uefi {
            // Declared, not inherited. This used to lean on the `.data` that `efi_main` opens
            // for `sond_systab`, and in between the module's zeroed arrays are emitted, which
            // open `.bss`: the strings fell inside it and `as` refused the whole file with
            // "attempt to store non-zero value in section `.bss'", pointing at the string's line
            // rather than at whoever left the section open. The section in force is global state
            // of the file: whoever writes says where it writes.
            self.line(".data");
            // Pointers to these labels are stored as `.quad`, and a section that declares no
            // alignment records AddrAlign 1 and may begin anywhere.
            self.line(".p2align 3");
            for (label, bytes) in &strings {
                let mut units: Vec<String> = bytes
                    .chars()
                    .map(|c| (c as u32 & 0xffff).to_string())
                    .collect();
                units.push("13".to_string()); // \r
                units.push("10".to_string()); // \n
                units.push("0".to_string()); // NUL
                self.line(&format!("{label}:\n    .short {}", units.join(", ")));
            }
        } else {
            self.line(".section .rodata");
            self.line(".p2align 3");
            for (label, bytes) in &strings {
                // Every control byte gets an octal escape, not just the two that read as
                // punctuation. A literal written `"ERROR\0"` used to land here as a raw NUL
                // inside the quotes, which ends the string as far as the assembler is
                // concerned: it reported `invalid character (0xa) in mnemonic` on a line the
                // programmer never wrote, and the build failed with nothing to grep for. The
                // trailing NUL that `.asciz` adds is separate from any the text itself holds.
                let escaped: String = bytes
                    .chars()
                    .map(|c| match c {
                        '"' => "\\\"".to_string(),
                        '\\' => "\\\\".to_string(),
                        '\n' => "\\n".to_string(),
                        '\t' => "\\t".to_string(),
                        c if (c as u32) < 0x20 || c as u32 == 0x7F => {
                            format!("\\{:03o}", c as u32)
                        }
                        other => other.to_string(),
                    })
                    .collect();
                self.line(&format!("{label}:"));
                self.line(&format!("    .asciz \"{escaped}\""));
            }
        }
    }

    /// `--encrypt-strings`: emit every interned string literal ENCRYPTED into writable `.data`, a
    /// pointer/length table over them, a one-shot guard flag, and the `__sond_deobf_strings` routine
    /// that decrypts them in place. The cipher is a rotating XOR: byte `i` of a literal is masked
    /// with `key + i*STEP (mod 256)`, with `key` chosen per build. Correctness is identical: the
    /// routine runs (guarded, once) at the top of every function, so a literal is always plaintext
    /// in memory before any code reads it.
    ///
    /// All symbols here are file-local (no `.globl`), so none is exported from a `.so`; the routine
    /// is reached only by same-file `call`s.
    fn emit_encrypted_strings(&mut self) {
        let strings = std::mem::take(&mut self.strings);
        let key = self.obf.key;
        let step = crate::codegen::OBF_STR_STEP;

        // The encrypted bytes, in `.data` (writable, so they can be decrypted in place).
        self.line(".data");
        for (label, text) in &strings {
            let bytes = text.as_bytes();
            let mut k = key;
            let mut enc: Vec<String> = Vec::with_capacity(bytes.len() + 1);
            for b in bytes {
                enc.push((b ^ k).to_string());
                k = k.wrapping_add(step);
            }
            // A trailing NUL terminator, left in the clear (it is not part of the content and is
            // never decrypted): `.asciz` added one too, so C-string consumers are unchanged.
            enc.push("0".to_string());
            self.line(&format!("{label}:"));
            self.line(&format!("    .byte {}", enc.join(", ")));
        }
        // The (pointer, length) table the routine walks, plus the count and the one-shot guard.
        self.line(".p2align 3");
        self.line("__sond_str_table:");
        for (label, text) in &strings {
            self.line(&format!("    .quad {label}, {}", text.len()));
        }
        self.line(&format!("__sond_str_count: .quad {}", strings.len()));
        self.line("__sond_deobf_done: .quad 0");

        // The decrypt routine. It preserves every register a caller might hold (it is called at a
        // function entry while the argument registers are still live), touches no `%r15`/arena, and
        // calls nothing, so stack alignment is irrelevant.
        self.line(".text");
        self.line("__sond_deobf_strings:");
        for r in ["%rdi", "%rsi", "%rdx", "%rcx", "%rax", "%r8", "%r9"] {
            self.line(&format!("    pushq {r}"));
        }
        // Guard: decrypt at most once.
        self.line("    movq __sond_deobf_done(%rip), %rax");
        self.line("    testq %rax, %rax");
        self.line("    jnz .Lsond_deobf_ret");
        self.line("    movq $1, %rax");
        self.line("    movq %rax, __sond_deobf_done(%rip)");
        // rsi = &table, rcx = entry count.
        self.line("    leaq __sond_str_table(%rip), %rsi");
        self.line("    movq __sond_str_count(%rip), %rcx");
        self.line("    testq %rcx, %rcx");
        self.line("    jz .Lsond_deobf_ret");
        self.line(".Lsond_deobf_each:");
        self.line("    movq (%rsi), %rdi"); // ptr to the literal's bytes
        self.line("    movq 8(%rsi), %rdx"); // its length
        self.line(&format!("    movb ${key}, %r8b")); // running key = base
        self.line(".Lsond_deobf_byte:");
        self.line("    testq %rdx, %rdx");
        self.line("    jz .Lsond_deobf_next");
        self.line("    movb (%rdi), %al");
        self.line("    xorb %r8b, %al");
        self.line("    movb %al, (%rdi)");
        self.line(&format!("    addb ${step}, %r8b")); // key += STEP (mod 256)
        self.line("    incq %rdi");
        self.line("    decq %rdx");
        self.line("    jmp .Lsond_deobf_byte");
        self.line(".Lsond_deobf_next:");
        self.line("    addq $16, %rsi"); // next (ptr, len) pair
        self.line("    decq %rcx");
        self.line("    jnz .Lsond_deobf_each");
        self.line(".Lsond_deobf_ret:");
        for r in ["%r9", "%r8", "%rax", "%rcx", "%rdx", "%rsi", "%rdi"] {
            self.line(&format!("    popq {r}"));
        }
        self.line("    ret");
    }
}

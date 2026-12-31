// Entry points of the libOS image (AArch64). Everything here lives in the
// image's text, which is the redirect passthrough range: an `svc` issued
// from it always reaches the Kernel.

.macro SAVE_SIMD
    sub sp, sp, #528
    stp q0, q1, [sp, #0]
    stp q2, q3, [sp, #32]
    stp q4, q5, [sp, #64]
    stp q6, q7, [sp, #96]
    stp q8, q9, [sp, #128]
    stp q10, q11, [sp, #160]
    stp q12, q13, [sp, #192]
    stp q14, q15, [sp, #224]
    stp q16, q17, [sp, #256]
    stp q18, q19, [sp, #288]
    stp q20, q21, [sp, #320]
    stp q22, q23, [sp, #352]
    stp q24, q25, [sp, #384]
    stp q26, q27, [sp, #416]
    stp q28, q29, [sp, #448]
    stp q30, q31, [sp, #480]
    mrs x9, fpsr
    mrs x10, fpcr
    str x9, [sp, #512]
    str x10, [sp, #520]
.endm

.macro RESTORE_SIMD
    ldr x9, [sp, #512]
    ldr x10, [sp, #520]
    msr fpsr, x9
    msr fpcr, x10
    ldp q0, q1, [sp, #0]
    ldp q2, q3, [sp, #32]
    ldp q4, q5, [sp, #64]
    ldp q6, q7, [sp, #96]
    ldp q8, q9, [sp, #128]
    ldp q10, q11, [sp, #160]
    ldp q12, q13, [sp, #192]
    ldp q14, q15, [sp, #224]
    ldp q16, q17, [sp, #256]
    ldp q18, q19, [sp, #288]
    ldp q20, q21, [sp, #320]
    ldp q22, q23, [sp, #352]
    ldp q24, q25, [sp, #384]
    ldp q26, q27, [sp, #416]
    ldp q28, q29, [sp, #448]
    ldp q30, q31, [sp, #480]
    add sp, sp, #528
.endm

// x12 = interrupted SP on entry and selected top on return. Compare
// the entire public task identity, independent of libc TLS and of the
// namespace-visible id. On reentry keep the current stack depth. Only
// x9-x14 and NZCV are scratch, and no memory on either stack is used.
.macro WORK_SP
    mrs x9, tpidrro_el0
    cbz w9, 9f
    adr x10, LIBOS_WORK
    mov x11, #{work_slots}
7:
    ldar w13, [x10]
    cmp w9, w13
    b.eq 8f
    add x10, x10, #16
    subs x11, x11, #1
    b.ne 7b
    b 9f
8:
    ldr x13, [x10, #8]
    sub x14, x12, x13
    cmp x14, #{work_pages}, lsl #12
    b.ls 9f
    add x12, x13, #{work_pages}, lsl #12
9:
.endm

.macro ZERO_SCRATCH
    mov x1, xzr
    mov x2, xzr
    mov x3, xzr
    mov x4, xzr
    mov x5, xzr
    mov x6, xzr
    mov x7, xzr
    mov x8, xzr
    mov x9, xzr
    mov x10, xzr
    mov x11, xzr
    mov x12, xzr
    mov x13, xzr
    mov x14, xzr
    mov x15, xzr
    mov x17, xzr
    mov x18, xzr
    mov x29, xzr
    mov x30, xzr
.endm

// Image entry: the stack is the untouched initial Linux stack. The image
// returns the original entry, which is entered with the registers the loader
// would have given it (all zero) and the same stack.
.section .text._start, "ax"
.global _start
_start:
    mov x0, sp
    bl libos_start
    mov x16, x0
    mov x0, xzr
    ZERO_SCRATCH
    br x16

.text
// The dynamic linker enters the program here (auxv AT_ENTRY was replaced)
// after every initial library is loaded and before any program code runs:
// x0 = the dynamic linker's finalizer, sp = the initial stack.
.global libos_main_hook
libos_main_hook:
    mov x19, x0
    mov x0, sp
    bl libos_pre_main
    mov x16, x0
    mov x0, x19
    mov x19, xzr
    br x16

// SVC redirect handler: x0 = frame (on the selected stack, sp = frame),
// x1 = call number. The application's vector registers are live and are not
// in the frame, so they are kept around the Rust code (x2 = where; an
// rt_sigreturn replaces them). Resumes through SVC_REDIRECT_OP_RETURN_V1,
// which restores every general register.
.global libos_redirect_entry
libos_redirect_entry:
    mov x19, x0
    SAVE_SIMD
    mov x2, sp
    // The saved frame stays on the selected stack. A vfork child may
    // have only a few KiB between that frame and its parent's saved LR.
    mov x20, x1
    mov x21, x2
    mov x0, x2
    bl libos_vfork_stack
    mov sp, x0
    mov x22, xzr
    cmp x20, #{munmap}
    b.ne .Ldispatch
    mov x0, x19
    mov x1, x21
    bl libos_unmap_stack
    cbz x0, .Lrestore
    cbz x1, .Ldispatch
    mov x19, x0
    mov x21, x1
    mov sp, x1
    adr x22, UNMAP_LOCK
.Ldispatch:
    mov x0, x19
    mov x1, x20
    mov x2, x21
    bl libos_redirect
.Lrestore:
    mov sp, x21
    RESTORE_SIMD
    // No stack access after releasing the shared unmap scratch area.
    // x19 names a separate frame held until this return has completed.
    cbz x22, .Lresume
    stlr wzr, [x22]
.Lresume:
    // SVC_REDIRECT_OP_RETURN_V1: x1 = frame, x2-x5 must be zero.
    mov x1, x19
    mov x0, #2
    mov x2, xzr
    mov x3, xzr
    mov x4, xzr
    mov x5, xzr
    mov x8, #665
    svc #0
    brk #0

// Signal upcall entry (signal.rs): the Kernel enters here at a return to
// EL0 with sp = the reserve below the interrupted stack pointer; no register
// carries anything (the Kernel keeps the interrupted ones for the fetch).
// The application's vector registers are live: they are kept here for the
// frame and restored before the return. Resumes at the handler through
// SVC_REDIRECT_OP_RETURN_V1 with the redirect frame the Rust code filled.
.global libos_signal_entry
libos_signal_entry:
    // The kernel has only adjusted SP. Do not write to that reserve:
    // it can lie in another coroutine's stack or an unmapped page.
    add x12, sp, #{signal_reserve}, lsl #12
    WORK_SP
    mov x2, x12
    sub sp, x12, #{signal_reserve}, lsl #12
    sub sp, sp, #304
    SAVE_SIMD
    add x0, sp, #528
    mov x1, sp
    bl libos_signal_upcall
    RESTORE_SIMD
    // SVC_REDIRECT_OP_RETURN_V1: x1 = frame, x2-x5 must be zero.
    mov x1, sp
    mov x0, #2
    mov x2, xzr
    mov x3, xzr
    mov x4, xzr
    mov x5, xzr
    mov x8, #665
    svc #0
    brk #0

// clone and clone3 for the application (clone.rs). Entered through the
// redirect's return with the application's registers, except x16 = the
// call's slot; this text is the passthrough range, so the call reaches the
// Kernel.
// x16 is a live Slot pointer in both returns. Save only the registers
// needed to choose a stack, in disjoint parent and child areas. In
// particular, do not touch a single byte under the application SP before
// switching, even on the parent's error return or when both SPs coincide.
.macro CLONE_SCRATCH offset
    stp x9, x10, [x16, #\offset]
    stp x11, x12, [x16, #(\offset+16)]
    stp x13, x14, [x16, #(\offset+32)]
    mrs x9, nzcv
    mov x10, sp
    stp x9, x10, [x16, #(\offset+48)]
    mov x12, sp
.endm

.global libos_clone_stub
libos_clone_stub:
    svc #0
    cbnz x0, .Lclone_parent
    CLONE_SCRATCH {child_save}
    ldar x13, [x16]
    tbnz x13, #0, .Lchild_ready
    cbz x13, .Lchild_ready
    // A fork in a synchronous handler can be inside this privately
    // copied mapping. Keep the interrupted frames above the new frame.
    sub x14, x12, x13
    cmp x14, #{work_pages}, lsl #12
    b.ls .Lchild_ready
    add x12, x13, #{work_pages}, lsl #12
.Lchild_ready:
    mov sp, x12
    add x9, x16, #{child_save}
    b .Lclone_ready
.Lclone_parent:
    CLONE_SCRATCH {parent_save}
    WORK_SP
    mov sp, x12
    add x9, x16, #{parent_save}
.Lclone_ready:
    sub sp, sp, #304
    stp x0, x1, [sp, #0]
    stp x2, x3, [sp, #16]
    stp x4, x5, [sp, #32]
    stp x6, x7, [sp, #48]
    ldp x2, x1, [x9, #48]
    ldp x11, x12, [x9, #16]
    ldp x13, x14, [x9, #32]
    ldp x9, x10, [x9]
    stp x8, x9, [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    stp x30, x1, [sp, #240]
    stp xzr, xzr, [sp, #256]
    stp x8, xzr, [sp, #272]
    stp xzr, xzr, [sp, #288]
    mov x0, sp
    mov x19, x0
    SAVE_SIMD
    bl libos_clone_return
    RESTORE_SIMD
    // SVC_REDIRECT_OP_RETURN_V1: x1 = frame, x2-x5 must be zero.
    mov x1, x19
    mov x0, #2
    mov x2, xzr
    mov x3, xzr
    mov x4, xzr
    mov x5, xzr
    mov x8, #665
    svc #0
    brk #0

// Called by a rewritten call site's trampoline: x0-x5 arguments, x6 number.
// x1-x18, x29, x30 and NZCV are kept by the trampoline.
.global libos_fast_entry
libos_fast_entry:
    stp x19, x30, [sp, #-16]!
    mov x19, sp
    mov x12, x19
    WORK_SP
    mov sp, x12
    SAVE_SIMD
    bl libos_fast
    RESTORE_SIMD
    mov sp, x19
    ldp x19, x30, [sp], #16
    ret

// Per-site trampoline (copied into the trampoline area, never run here).
// Selected numbers below 256 (four mask words) call libos_fast_entry; any
// other number runs `svc #0` with every register and the stack as the site
// left them. Both exits branch back to the site + 4. A served call that a
// signal ended (`libos_fast` returns -512, stage B2-3) is issued again by
// `svc #0` with the site's registers: the redirect serves it, and its
// return here (outside the libOS text) delivers the signal before the site
// resumes, as the Kernel does at a call's return.
.balign 8
.global libos_tramp_template
.global libos_tramp_back1
.global libos_tramp_back2
.global libos_tramp_mask
.global libos_tramp_fast
.global libos_tramp_end
libos_tramp_template:
    stp x16, x17, [sp, #-16]!
    // Keep the whole save area on this page, including fast_entry's
    // 16 bytes. Near the bottom use the ordinary redirected call.
    mov x16, sp
    and x16, x16, #0xf00
    cbz x16, 2f
    lsr x16, x8, #8
    cbnz x16, 2f
    lsr x16, x8, #6
    adr x17, libos_tramp_mask
    ldr x16, [x17, x16, lsl #3]
    lsr x16, x16, x8
    tbz x16, #0, 2f
    stp x29, x30, [sp, #-160]!
    stp x1, x2, [sp, #16]
    stp x3, x4, [sp, #32]
    stp x5, x6, [sp, #48]
    stp x7, x8, [sp, #64]
    stp x9, x10, [sp, #80]
    stp x11, x12, [sp, #96]
    stp x13, x14, [sp, #112]
    stp x15, x18, [sp, #128]
    mrs x9, nzcv
    stp x9, x0, [sp, #144]
    mov x6, x8
    ldr x16, libos_tramp_fast
    blr x16
    ldr x9, [sp, #144]
    cmn x0, #512
    b.eq 3f
    bl 4f
    ldp x29, x30, [sp], #176
libos_tramp_back1:
    b .
3:
    ldr x0, [sp, #152]
    bl 4f
    ldp x29, x30, [sp], #176
    b 5f
2:
    ldp x16, x17, [sp], #16
5:
    svc #0
libos_tramp_back2:
    b .
4:
    msr nzcv, x9
    ldp x1, x2, [sp, #16]
    ldp x3, x4, [sp, #32]
    ldp x5, x6, [sp, #48]
    ldp x7, x8, [sp, #64]
    ldp x9, x10, [sp, #80]
    ldp x11, x12, [sp, #96]
    ldp x13, x14, [sp, #112]
    ldp x15, x18, [sp, #128]
    ldp x16, x17, [sp, #160]
    ret
.balign 8
libos_tramp_mask:
    .quad 0, 0, 0, 0
libos_tramp_fast:
    .quad 0
libos_tramp_end:

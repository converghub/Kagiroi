// One position-independent AArch64 ELF image, linked into IOOS as read-only
// bytes. Local differences are file offsets. No dynamic relocations or imports.
// GNU libc finds the versioned function through PT_DYNAMIC and DT_HASH.
.pushsection .rodata.kagiroi_linux_vdso,"a",%progbits
.balign 8
.global __kagiroi_linux_vdso_begin
.hidden __kagiroi_linux_vdso_begin
__kagiroi_linux_vdso_begin:
.Lbase:
.ascii "\177ELF"
.byte 2, 1, 1, 0
.zero 8
.hword 3, 183                     // ET_DYN, EM_AARCH64
.word 1
.xword 0, 64, 0                  // entry, program headers, section headers
.word 0
.hword 64, 56, 2, 0, 0, 0
.word 1, 5                       // PT_LOAD, read + execute
.xword 0, 0, 0
.xword .Lend-.Lbase, .Lend-.Lbase, 4096
.word 2, 4                       // PT_DYNAMIC, read only
.xword .Ldyn-.Lbase, .Ldyn-.Lbase, .Ldyn-.Lbase
.xword .Ldynend-.Ldyn, .Ldynend-.Ldyn, 8

.Ldyn:
.xword 4, .Lhash-.Lbase          // DT_HASH
.xword 5, .Lstr-.Lbase           // DT_STRTAB
.xword 6, .Lsym-.Lbase           // DT_SYMTAB
.xword 10, .Lstrend-.Lstr        // DT_STRSZ
.xword 11, 24                    // DT_SYMENT
.xword 14, .Lsoname-.Lstr        // DT_SONAME
.xword 0x6ffffff0, .Lversym-.Lbase
.xword 0x6ffffffc, .Lversions-.Lbase
.xword 0x6ffffffd, 1
.xword 0, 0
.Ldynend:
.Lhash:
.word 1, 5, 1, 0, 2, 3, 4, 0    // clock, timeval, process ID and signal return
.balign 8
.Lsym:
.zero 24                         // STN_UNDEF
.word .Lname-.Lstr
.byte 0x12, 0                    // STB_GLOBAL | STT_FUNC
.hword 1
.xword .Lclock-.Lbase, .Lclockend-.Lclock
.word .Ltime_name-.Lstr
.byte 0x12, 0
.hword 1
.xword .Ltime-.Lbase, .Ltimeend-.Ltime
.word .Lpid_name-.Lstr
.byte 0x12, 0
.hword 1
.global __kagiroi_linux_vdso_getpid_value
.hidden __kagiroi_linux_vdso_getpid_value
__kagiroi_linux_vdso_getpid_value:
.xword .Lpidsys-.Lbase, .Lpidsysend-.Lpidsys
.word .Lsigreturn_name-.Lstr
.byte 0x12,0
.hword 1
.xword .Lsigreturn-.Lbase, .Lsigreturn_end-.Lsigreturn
.Lversym:
.hword 0, 2, 2, 2, 2
.balign 4
.Lversions:
.hword 1, 0, 2, 1               // version, flags, index, auxiliary count
.word 123718537, 20, 0            // ELF hash of LINUX_2.6.39
.word .Lversionname-.Lstr, 0
.Lstr:
.byte 0
.Lname: .asciz "__kernel_clock_gettime"
.Ltime_name: .asciz "__kernel_gettimeofday"
.Lpid_name: .asciz "__kagiroi_getpid"
.Lsigreturn_name: .asciz "__kernel_rt_sigreturn"
.Lversionname: .asciz "LINUX_2.6.39"
.Lsoname: .asciz "linux-vdso.so.1"
.Lstrend:

.balign 8
.global __kagiroi_linux_vdso_epoch
.hidden __kagiroi_linux_vdso_epoch
__kagiroi_linux_vdso_epoch:
.Lepoch: .xword -1                // old kernels keep both realtime syscalls
.Lfrequency: .xword 0             // installed once by the ELF loader
.Lvirtual: .xword 0               // negotiated monotonic domain for this boot

.balign 4
.Lclock:
    hint #34
    cbz x1, .Lclocksvc
    mov x2, x1
    mov w10, wzr
    mov x9, xzr
    cmp w0, #1
    b.eq .Lmonotonic
    cbz w0, .Lwall
    cmp w0, #5
    b.ne .Lclocksvc
.Lwall:
    adr x3, .Lepoch
    ldr x9, [x3]
    tbnz x9, #63, .Lfallback
    b .Lphysical
.Lmonotonic:
    ldr x3, .Lvirtual
    cbz x3, .Lphysical
    isb
    mrs x3, cntvct_el0
    b .Lconvert
.Lphysical:
    isb
    mrs x3, cntpct_el0
.Lconvert:
    ldr x4, .Lfrequency
    cbz x4, .Lfallback
    udiv x5, x3, x4
    msub x6, x5, x4, x3
    adds x5, x5, x9
    csinv x5, x5, xzr, cc        // same saturating seconds addition as Kernel
    movz x7, #0xca00
    movk x7, #0x3b9a, lsl #16
    mul x6, x6, x7
    udiv x6, x6, x4
    cbz w10, .Lstore
    mov x7, #1000
    udiv x6, x6, x7
.Lstore:
    stp x5, x6, [x2]
    mov x0, #0
    ret
.Lfallback:
    cbnz w10, .Ltimesvc
.Lclocksvc:
    mov x8, #113
    svc #0
    ret
.Lclockend:
.Ltime:
    hint #34
    cbz x0, .Ltimesvc
    cbnz x1, .Ltimesvc           // preserve timezone and null-output rules
    mov x2, x0
    mov w10, #1
    b .Lwall
.Ltimesvc:
    mov x8, #169
    svc #0
    ret
.Ltimeend:
.balign 4
.Lpidsys:
    hint #34
    mov x8, #172
    svc #0
    ret
.Lpidsysend:
.global __kagiroi_linux_vdso_getpid_fast
.hidden __kagiroi_linux_vdso_getpid_fast
__kagiroi_linux_vdso_getpid_fast:
    hint #34
    mrs x0, tpidrro_el0
    lsr x0, x0, #32
    ret
.org .Lbase+{sigret_offset}
.Lsigreturn:
    mov x8, #139
    svc #0
.Lsigreturn_end:
.Lend:
.global __kagiroi_linux_vdso_end
.hidden __kagiroi_linux_vdso_end
__kagiroi_linux_vdso_end:
.popsection

// Reuse a single stackless libc entry with successively smaller caller
// stacks. Lower four pages are mapped PROT_NONE and cannot be reclaimed.
.text
.global _start
_start:
    mov x20,sp
    mov x0,#0
    mov x1,#20480
    mov x2,#3
    mov x3,#0x22
    mov x4,#-1
    mov x5,#0
    mov x8,#222
    svc #0
    cmp x0,#0
    b.le failed
    mov x21,x0
    mov x1,#16384
    mov x2,#0
    mov x8,#226
    svc #0
    cbnz x0,failed
    add x22,x21,#16384
    adr x23,margins
    adr x24,results
    mov x25,#0
    adrp x26,:got:dup
    ldr x26,[x26,:got_lo12:dup]
1:
    ldr x27,[x23,x25]
    add sp,x22,x27
    mov x0,#1
    blr x26
    mov x9,sp
    mov sp,x20
    cmp x0,#0
    b.lt failed
    sub x9,x9,x22
    str x9,[x24,x25]
    mov x8,#57
    svc #0
    cbnz x0,failed
    add x25,x25,#8
    cmp x25,#48
    b.ne 1b
    mov x0,#1
    mov x1,x24
    mov x2,#48
    mov x8,#64
    svc #0
    mov x0,#0
    b finish
failed:
    mov x0,#88
finish:
    mov x8,#94
    svc #0
    brk #0
.section .rodata
.balign 16
margins: .quad 4096,2048,512,192,176,16
.data
.balign 16
results: .space 48

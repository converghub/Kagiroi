// AArch64 Linux diagnostic. The measured call runs at the top of a private
// 128 KiB canary buffer. Report the greatest touched depth, and separately
// the first handler SP on an installed alternate stack.
#ifndef MARGIN
#define MARGIN 512
#endif
.text
.global _start
_start:
    adrp x25, stack_top
    add x25,x25,:lo12:stack_top
    mov sp,x25
    adr x26, results
    mov x8,#172
    svc #0
    mov x23,x0
    mov x8,#178
    svc #0
    mov x24,x0

    adr x0, alt_spec
    adr x9, alt_space
    str x9,[x0]
    mov x1,#0
    mov x8,#132
    svc #0
    str x0,[x26,#0]
    mov x0,#10
    adr x1,action
    adr x9,handler
    str x9,[x1]
    mov x2,#0
    mov x3,#8
    mov x8,#134
    svc #0
    str x0,[x26,#8]

    bl canary
    mov x0,#7
    adr x1,nofile
    mov x8,#163
    svc #0
    str x0,[x26,#16]
    bl depth
    str x0,[x26,#24]

    bl canary
    mov x0,#-100
    adr x1,name
    mov x2,#0
    mov x3,#0
    mov x8,#56
    svc #0
    str x0,[x26,#32]
    bl depth
    str x0,[x26,#40]
    ldr x0,[x26,#32]
    mov x8,#57
    svc #0

    bl canary
    mov x0,x23
    mov x1,x24
    mov x2,#10
    mov x8,#131
    svc #0
    str x0,[x26,#48]
    bl depth
    str x0,[x26,#56]
    // A standalone one-page stack above a two-page unmapped gap.
    mov x0,#0
    mov x1,#12288
    mov x2,#3
    mov x3,#0x22
    mov x4,#-1
    mov x5,#0
    mov x8,#222
    svc #0
    cmp x0,#0
    b.le fail
    mov x22,x0
    mov x1,#8192
    mov x8,#215
    svc #0
    str x0,[x26,#72]
    cbnz x0,emit
    add x9,x22,#8192
    add sp,x9,#MARGIN
    mov x0,#7
    adr x1,nofile
    mov x8,#163
    svc #0
    mov sp,x25
    str x0,[x26,#80]
    // SIGCHLD (fork) and CLONE_VM|CLONE_VFORK|SIGCHLD. Both sides
    // return to MARGIN bytes, including on an ordinary child exit.
    mov x21,#96
    mov x0,#17
    bl make_child
    mov x21,#104
    mov x0,#0x4111
    bl make_child
    mov x21,#136
    mov x0,#0
    bl make_child
    // Check a live SIMD lane and NZCV across a redirect.
    mov x9,#0x1269
    fmov d31,x9
    cmp x9,x9
    add x9,x22,#8192
    add sp,x9,#MARGIN
    mov x0,#7
    adr x1,nofile
    mov x8,#163
    svc #0
    mov sp,x25
    mrs x11,nzcv
    str x11,[x26,#112]
    fmov x11,d31
    str x11,[x26,#120]
    str x0,[x26,#128]
    add x0,x22,#8192
    mov x1,#4096
    mov x8,#215
    svc #0
    str x0,[x26,#88]
    b emit
fail:
    str x0,[x26,#72]
emit:
    mov x0,#1
    mov x1,x26
    mov x2,#144
    mov x8,#64
    svc #0
    mov x0,#0
    mov x8,#94
    svc #0
make_child:
    mov x1,#0
    mov x2,#0
    mov x3,#0
    mov x4,#0
    mov x8,#220
    cmp x21,#136
    b.ne 1f
    adr x0,shared_request
    mov x1,#88
    mov x8,#435
1:
    add x9,x22,#8192
    add sp,x9,#MARGIN
    svc #0
    mov x10,sp
    add x11,x22,#8192
    add x11,x11,#MARGIN
    cmp x10,x11
    b.ne bad_context
    cmp x8,#435
    b.eq 2f
    cbnz x1,bad_context
2:
    cbz x0,in_child
    mov sp,x25
    cmp x0,#0
    b.lt child_error
    add x1,x26,x21
    mov x2,#0
    mov x3,#0
    mov x8,#260
    svc #0
    cmp x0,#0
    b.lt child_error
    ret
child_error:
    str x0,[x26,x21]
    ret
bad_context:
    mov x0,#89
    mov x8,#93
    svc #0
    brk #0
in_child:
    mov x0,#7
    adr x1,nofile
    mov x8,#163
    svc #0
    cmp x0,#0
    cset x0,ne
    mov x8,#93
    svc #0
    brk #0
handler:
    mov x0,sp
    adr x1,alt_end
    sub x1,x1,x0
    adr x2,results
    str x1,[x2,#64]
    mov x8,#139
    svc #0
canary:
    sub x12,x25,#32,lsl #12
    mov x11,#0xaaaaaaaaaaaaaaaa
1:
    stp x11,x11,[x12],#16
    cmp x12,x25
    b.ne 1b
    ret
depth:
    sub x12,x25,#32,lsl #12
    mov x11,#0xaaaaaaaaaaaaaaaa
2:
    ldr x10,[x12]
    cmp x10,x11
    b.ne 3f
    add x12,x12,#8
    cmp x12,x25
    b.ne 2b
3:
    sub x0,x25,x12
    ret
.data
.balign 16
shared_request: .quad 0x4100,0,0,0,17,0,0,0,0,0,0
alt_spec: .quad 0,0,65536
action: .quad 0,0x08000004,0,0
name: .asciz "/usr/bin/python3.11"
.bss
.balign 16
results: .space 144
nofile: .space 16
.balign 4096
alt_space: .space 65536
alt_end:
stack_area: .space 131072
stack_top:

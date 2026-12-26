%define MAX_CORE 32
; 固定配置先 (物理) にあわせて即値を正しく埋めるため ORG を指定
org 0x7000

section .ap_tramp align=1 progbits
    ; SIPI starts exactly at the 4KiB vector base. Keep executable bytes at
    ; offset zero and place the mutable Rust/ASM shared structure after them.
[BITS 16]
    jmp short ap_trampoline_start
    times 8-($-$$) db 0

    ; ApShare structure (pml4_phys, exact stack, entry64, descriptor)
AP_SHARE:
    ; pml4_phys (u64)
    dq 0
    ; stack_top for descriptor.logical_slot
    dq 0
    ; entry64 (ap_main ポインタ)
    dq 0
    ; ApBootDescriptorV1 { apic_id:u32, logical_slot:u32, nonce:u64 }
    dd 0xffffffff
    dd 0xffffffff
    dq 0

    global ap_trampoline_start
ap_trampoline_start:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax

    lgdt [gdt_descriptor]

    mov eax, cr0
    or eax, 1            ; PE=1
    mov cr0, eax

    ; Far jump via retf to 32-bit protected mode
    push CODE32_SEL
    push protected_entry
    retf

[BITS 32]
protected_entry:
    mov ax, DATA32_SEL
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov esp, 0x7200

    ; Enable PAE
    mov eax, cr4
    or eax, 1<<5         ; PAE
    mov cr4, eax

    ; Load PML4 physical address from AP_SHARE
    mov eax, dword [ap_share_ptr]
    mov eax, dword [eax]
    mov cr3, eax

    ; Enable LME (long mode)
    mov ecx, 0xC0000080
    rdmsr
    or eax, (1<<8) | (1<<11)
    wrmsr

    ; Enable paging
    mov eax, cr0
    or eax, 1<<31
    mov cr0, eax

    ; Far jump to 64bit
    push CODE64_SEL
    push long_mode_entry
    retf

[BITS 64]
long_mode_entry:
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax

    ; 共有領域ベース取得（CPUIDで壊れたRBXを使わない）
    mov r8, qword [ap_share_ptr]

    ; xAPIC ID を CPUID(EAX=1).EBX[31:24] から取得し、private
    ; descriptor と一致しない AP は Rust/per-core state に触れず park する。
    mov eax, 1
    cpuid
    mov edi, ebx
    shr edi, 24
    cmp edi, dword [r8 + 24]
    jne halt_loop
    mov esi, dword [r8 + 28]
    cmp esi, MAX_CORE
    jae halt_loop
    test esi, esi
    jz halt_loop
    mov rdx, qword [r8 + 32]
    test rdx, rdx
    jz halt_loop

    mov rsp, qword [r8 + 8]
    test rsp, rsp
    jz halt_loop
    mov rax, qword [r8 + 16]
    test rax, rax
    jz halt_loop
    call rax
halt_loop:
    hlt
    jmp halt_loop

    align 8
GDT:
    dq 0
    dq 0x00cf9a000000ffff
    dq 0x00cf92000000ffff
    dq 0x00af9a000000ffff

CODE32_SEL equ 0x08
DATA32_SEL equ 0x10
CODE64_SEL equ 0x18

    align 1

gdt_descriptor:
    dw GDT_end - GDT - 1
    dd GDT
GDT_end:

    align 4
ap_share_ptr:
    dq AP_SHARE

    global ap_trampoline_end
ap_trampoline_end:

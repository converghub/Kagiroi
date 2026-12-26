.section .text
.globl _start
_start:
    movq %rsp, %rbp

    # argc == 1
    movq 0(%rbp), %rax
    cmpq $1, %rax
    jne fail_stack

    # argv[0] non-null and starts with 'l'
    movq 8(%rbp), %rbx
    testq %rbx, %rbx
    je fail_stack
    movb 0(%rbx), %al
    cmpb $'l', %al
    jne fail_stack

    # walk envp to auxv (argv is argc+1 pointers)
    leaq 8(%rbp), %rsi      # argv[0]
    movq 0(%rbp), %rcx
    leaq 1(%rcx), %rdx      # argc + 1 (argv NULL)
    shlq $3, %rdx
    addq %rdx, %rsi         # envp[0]
env_loop:
    movq 0(%rsi), %rax
    addq $8, %rsi
    testq %rax, %rax
    jne env_loop
    # rsi now points to auxv[0].a_type

    # find AT_PAGESZ=4096
    xorl %r12d, %r12d
aux_loop:
    movq 0(%rsi), %rax
    movq 8(%rsi), %rbx
    testq %rax, %rax
    je aux_done
    cmpq $6, %rax           # AT_PAGESZ
    jne aux_next
    cmpq $4096, %rbx
    jne fail_aux
    movl $1, %r12d
aux_next:
    addq $16, %rsi
    jmp aux_loop
aux_done:
    cmpl $1, %r12d
    jne fail_aux

    call write_stack_ok

    # SYS_getpid (39) -> rax > 0
    movl $39, %eax
    syscall
    testq %rax, %rax
    jle fail_getpid
    call write_getpid_ok

    # SYS_mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0)
    xorl %edi, %edi         # addr=NULL
    movl $4096, %esi        # len
    movl $3, %edx           # prot=R|W
    movl $0x22, %r10d       # flags=PRIVATE|ANON
    movq $-1, %r8           # fd=-1
    xorl %r9d, %r9d         # offset=0
    movl $9, %eax           # SYS_mmap
    syscall
    testq %rax, %rax
    js fail_mmap
    movq %rax, %r13         # save addr

    # SYS_munmap(addr, 4096)
    movq %r13, %rdi
    movl $4096, %esi
    movl $11, %eax          # SYS_munmap
    syscall
    testq %rax, %rax
    js fail_munmap
    call write_mmap_ok

    # SYS_exit(0)
    movl $60, %eax
    xorl %edi, %edi
    syscall

fail_stack:
    leaq msg_fail_stack(%rip), %rsi
    movl $msg_fail_stack_len, %edx
    jmp fail_write_and_exit
fail_aux:
    leaq msg_fail_aux(%rip), %rsi
    movl $msg_fail_aux_len, %edx
    jmp fail_write_and_exit
fail_getpid:
    leaq msg_fail_getpid(%rip), %rsi
    movl $msg_fail_getpid_len, %edx
    jmp fail_write_and_exit
fail_mmap:
    leaq msg_fail_mmap(%rip), %rsi
    movl $msg_fail_mmap_len, %edx
    jmp fail_write_and_exit
fail_munmap:
    leaq msg_fail_munmap(%rip), %rsi
    movl $msg_fail_munmap_len, %edx
    jmp fail_write_and_exit

fail_write_and_exit:
    # write(fd=1, buf=rsi, len=rdx)
    movl $1, %eax
    movl $1, %edi
    syscall
    # exit(2)
    movl $60, %eax
    movl $2, %edi
    syscall

write_stack_ok:
    leaq msg_stack_ok(%rip), %rsi
    movl $msg_stack_ok_len, %edx
    jmp write_stdout
write_getpid_ok:
    leaq msg_getpid_ok(%rip), %rsi
    movl $msg_getpid_ok_len, %edx
    jmp write_stdout
write_mmap_ok:
    leaq msg_mmap_ok(%rip), %rsi
    movl $msg_mmap_ok_len, %edx
    jmp write_stdout

write_stdout:
    movl $1, %eax
    movl $1, %edi
    syscall
    ret

.section .rodata
msg_stack_ok:
    .ascii "[COMPAT][LINUX] v1 stack ok\n"
    .set msg_stack_ok_len, . - msg_stack_ok
msg_getpid_ok:
    .ascii "[COMPAT][LINUX] v1 getpid ok\n"
    .set msg_getpid_ok_len, . - msg_getpid_ok
msg_mmap_ok:
    .ascii "[COMPAT][LINUX] v1 mmap ok\n"
    .set msg_mmap_ok_len, . - msg_mmap_ok
msg_fail_stack:
    .ascii "[COMPAT][LINUX] v1 FAIL stack\n"
    .set msg_fail_stack_len, . - msg_fail_stack
msg_fail_aux:
    .ascii "[COMPAT][LINUX] v1 FAIL auxv\n"
    .set msg_fail_aux_len, . - msg_fail_aux
msg_fail_getpid:
    .ascii "[COMPAT][LINUX] v1 FAIL getpid\n"
    .set msg_fail_getpid_len, . - msg_fail_getpid
msg_fail_mmap:
    .ascii "[COMPAT][LINUX] v1 FAIL mmap\n"
    .set msg_fail_mmap_len, . - msg_fail_mmap
msg_fail_munmap:
    .ascii "[COMPAT][LINUX] v1 FAIL munmap\n"
    .set msg_fail_munmap_len, . - msg_fail_munmap

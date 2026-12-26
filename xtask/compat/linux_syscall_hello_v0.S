.section .text
.globl _start
_start:
    movl $1, %eax           # SYS_write
    movl $1, %edi           # fd=1 (stdout)
    leaq msg(%rip), %rsi
    movl $msg_len, %edx
    syscall

    movl $60, %eax          # SYS_exit
    xorl %edi, %edi         # status=0
    syscall

.section .rodata
msg:
    .ascii "[COMPAT][LINUX] v0 hello\n"
    .set msg_len, . - msg
